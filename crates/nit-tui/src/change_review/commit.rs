//! A small commit takes one Git call. For a large commit, cache a bounded
//! index and just the most recent file's patch, all on the review worker.
use super::*;

struct File {
    path: PathBuf,
    previous: Option<PathBuf>,
}

pub(super) struct Patch {
    files: Vec<File>,
    limited: bool,
    loaded: Option<usize>,
    output: GitOutput,
}

fn show(root: &Path, id: &str, file: Option<&File>, names: bool) -> Result<GitOutput, String> {
    let mut args: Vec<&OsStr> = [
        "show",
        "--no-show-signature",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--find-renames",
        "-l200",
        "--submodule=short",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--format=",
        "--first-parent",
        "--root",
    ]
    .into_iter()
    .map(OsStr::new)
    .collect();
    if names {
        args.extend([OsStr::new("--name-status"), OsStr::new("-z")]);
    }
    args.extend([OsStr::new(id), OsStr::new("--")]);
    // git() passes --literal-pathspecs; never interpret a path as an option
    // or glob. Both paths are needed to keep a rename a single change.
    if let Some(file) = file {
        if let Some(old) = &file.previous {
            args.push(old.as_os_str());
        }
        args.push(file.path.as_os_str());
    }
    git(root, args, if names { MAX_STATUS } else { MAX_PATCH })
}

fn index(output: GitOutput) -> Result<(Vec<File>, bool), String> {
    let mut fields = output
        .bytes
        .split_inclusive(|b| *b == 0)
        .map_while(|value| value.strip_suffix(&[0]));
    let mut files = Vec::new();
    let mut limited = output.truncated;
    let path = |raw: &[u8]| {
        let value = os_path(raw);
        if value.as_os_str().is_empty()
            || !value
                .components()
                .all(|p| matches!(p, std::path::Component::Normal(_)))
        {
            return Err("Invalid commit path".to_owned());
        }
        Ok(value)
    };
    while let Some(status) = fields.next() {
        if files.len() >= MAX_FILES {
            limited = true;
            break;
        }
        let Some(first) = fields.next() else {
            limited = true;
            break;
        };
        let mut file = File {
            path: path(first)?,
            previous: None,
        };
        if status.starts_with(b"R") || status.starts_with(b"C") {
            let Some(second) = fields.next() else {
                limited = true;
                break;
            };
            file.previous = Some(file.path);
            file.path = path(second)?;
        }
        files.push(file);
    }
    if files.is_empty() {
        return Err("Cannot list files in this large commit".into());
    }
    Ok((files, limited))
}

impl Patch {
    fn new(root: &Path, id: &str) -> Result<Self, String> {
        let output = show(root, id, None, false)?;
        let (files, limited) = if output.truncated {
            index(show(root, id, None, true)?)?
        } else {
            (Vec::new(), false)
        };
        // A single-file commit already contains exactly the desired preview.
        let loaded = (files.len() <= 1 && !limited).then_some(0);
        Ok(Self {
            files,
            limited,
            loaded,
            output,
        })
    }
}

pub(super) fn load(
    review: &mut ChangeReview,
    id: &str,
    file: usize,
    cache: &mut HistoryCache,
) -> Result<(), String> {
    let entry = if let Some(pos) = cache.patches.iter().position(|(key, _)| key == id) {
        &mut cache.patches[pos].1
    } else {
        let patch = Patch::new(&review.root, id)?;
        if cache.patches.len() == PATCH_CACHE_LIMIT {
            cache.patches.pop_front();
        }
        cache.patches.push_back((id.to_owned(), patch));
        &mut cache.patches.back_mut().unwrap().1
    };
    review.commit_file_count = entry.files.len();
    review.file_list_limited = entry.limited;
    let selected = file.min(entry.files.len().saturating_sub(1));
    review.commit_file = selected;
    if entry.loaded != Some(selected) {
        let target = &entry.files[selected];
        // Keep the selected path visible even if Git cannot isolate its diff.
        if let Some(path) = target.path.to_str() {
            review.preview_files.insert(0, path.to_owned());
        }
        let output = show(&review.root, id, Some(target), false)?;
        // Literal paths can still name a directory on the opposite side of
        // a file/directory replacement. Never attribute a sibling's patch.
        let text = String::from_utf8_lossy(&output.bytes);
        let header: Vec<_> = text
            .lines()
            .take_while(|line| !line.starts_with("@@"))
            .map(str::to_owned)
            .collect();
        if text
            .lines()
            .filter(|s| s.starts_with("diff --git "))
            .count()
            != 1
            || patch::filename(&header).as_deref().map(Path::new) != Some(target.path.as_path())
        {
            return Err("Cannot isolate the selected file's patch".into());
        }
        entry.output = output;
        entry.loaded = Some(selected);
    }
    review.preview = String::from_utf8_lossy(&entry.output.bytes)
        .lines()
        .map(str::to_owned)
        .collect();
    review.patch_limited = entry.output.truncated;
    if review.patch_limited {
        review.preview.push("… patch preview truncated".into());
    } else if review.preview.is_empty() {
        review
            .preview
            .push("This commit has no file changes.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_index_pairs_renames_drops_partial_records_and_limits_count() {
        let mut bytes = b"R100\0old file\0new file\0M\0last path".to_vec();
        let (files, limited) = index(GitOutput {
            bytes: bytes.clone(),
            truncated: true,
        })
        .unwrap();
        assert!(limited);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].previous.as_deref(), Some(Path::new("old file")));
        assert_eq!(files[0].path, Path::new("new file"));
        bytes.push(0);
        bytes.extend(b"A\0path\0".repeat(MAX_FILES));
        let (files, limited) = index(GitOutput {
            bytes,
            truncated: false,
        })
        .unwrap();
        assert_eq!(files.len(), MAX_FILES);
        assert!(limited);
    }

    #[test]
    fn huge_first_patch_does_not_hide_last_file_or_reuse_an_earlier_selection() {
        use crate::widgets::change_review_view::{interaction, jump_file};
        use nit_core::{AppState, Buffer};
        use ratatui::layout::Rect;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let run = |args: &[&str]| git(root, args.iter().copied(), MAX_STATUS).unwrap();
        run(&["init", "-q"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "test@example.invalid"]);
        run(&["config", "commit.gpgsign", "false"]);
        std::fs::write(root.join("a.txt"), "huge\n".repeat(MAX_PATCH / 3)).unwrap();
        for i in 0..368 {
            std::fs::write(root.join(format!("f{i:03}.txt")), "ordinary\n").unwrap();
        }
        std::fs::write(root.join("z1.txt"), "other file\n").unwrap();
        std::fs::write(root.join("z[1].txt"), "literal last file\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-qm", "many changes"]);
        let mut cache = HistoryCache::default();
        let mut review = read_review(root, None, true, &mut cache).unwrap();
        assert_eq!(review.commit_file_count, 371);
        assert_eq!(review.preview_files[&0], "a.txt");
        assert!(review.patch_limited);
        assert!(!review.file_list_limited);
        let area = Rect::new(0, 0, 60, 22);
        review.horizontal_scroll = 5;
        review.history_patch_open = true;
        assert!(jump_file(&mut review, area, 1));
        assert!(review.preview.is_empty() && review.refresh && !interaction::ready(&review));
        let mut runtime = ReviewRuntime {
            cache,
            ..Default::default()
        };
        runtime.tick(root, &mut review);
        assert!(runtime.pending.is_some());
        assert!(jump_file(&mut review, area, 10));
        assert_eq!(review.commit_file, 11);
        assert!(jump_file(&mut review, area, isize::MAX));
        assert_eq!(review.commit_file, 370);
        assert_eq!(review.horizontal_scroll, 0);
        assert!(runtime.requested != selected_target(&review));
        let deadline = Instant::now() + Duration::from_secs(10);
        while runtime.pending.is_some() {
            runtime.tick(root, &mut review);
            assert!(Instant::now() < deadline);
            assert_eq!(review.commit_file, 370);
            thread::sleep(Duration::from_millis(5));
        }
        let last = review;
        assert!(last.history_patch_open);
        assert_eq!(last.commit_file, 370);
        assert_eq!(last.preview_files[&0], "z[1].txt");
        assert!(!last.patch_limited);
        assert!(last.preview.iter().any(|s| s == "+literal last file"));
        assert_eq!(last.line_numbers.last(), Some(&(0, 1)));
        let mut state = AppState::new(
            root.into(),
            Buffer::empty("e", None),
            Buffer::empty("n", None),
        );
        state.change_review = last;
        let context = interaction::context(&state).unwrap();
        assert_eq!(context.0, "z[1].txt");
        assert_eq!(context.1, state.change_review.preview_commit);
        assert!(jump_file(&mut state.change_review, area, isize::MIN));
        assert!(interaction::context(&state).is_none());
        assert_eq!(state.change_review.commit_file, 0);
    }
}
