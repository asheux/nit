//! Run with cargo test --release -p nit-tui --lib saved_scan_benchmark -- --ignored --nocapture
use super::*;

const TARGET: &str = "probe_0.rs";
const GOOD: &str = "fn probe_0(x: i32) { if x > 0 && x < 2 {} }\n";
const BAD: &str = "fn probe_0(x: i32) { if x > 0 && x < 1 {} }\n";

#[test]
fn identical_rewrite_reuses_guard_analysis() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join(TARGET);
    let mut cache = Cache::new();
    let scan = |cache: &mut Cache| {
        check(&root, std::iter::once(Ok(path.clone())), cache, |_| true).unwrap()
    };

    std::fs::write(&path, GOOD).unwrap();
    assert_eq!(scan(&mut cache).coverage.constant, 0);
    // Mark this allocation without changing any guard or digest. A fresh parse
    // cannot reproduce the spare capacity just by getting the same address.
    let guards = cache.get_mut(&path).unwrap().guards.as_mut().unwrap();
    guards.reserve_exact(64);
    let allocation = (guards.as_ptr(), guards.capacity());
    std::fs::write(&path, GOOD).unwrap();
    assert!(unchanged(&root, &cache, None));
    assert_eq!(scan(&mut cache).coverage.constant, 0);
    let guards = cache[&path].guards.as_ref().unwrap();
    assert_eq!((guards.as_ptr(), guards.capacity()), allocation);

    std::fs::write(&path, BAD).unwrap();
    assert!(!unchanged(&root, &cache, None));
    assert_eq!(scan(&mut cache).coverage.constant, 1);
}

fn fixture(root: &Path) -> usize {
    // Half the files have one condition, staying below the evidence cap.
    let mut bytes = 0;
    for i in 0..200 {
        for (ext, guarded, plain) in [
            ("rs", GOOD, "fn probe_0() {}\n"),
            (
                "py",
                "def probe_0(x):\n    if x > 0 and x < 2:\n        pass\n",
                "def probe_0():\n    pass\n",
            ),
            (
                "js",
                "function probe_0(x) { if (x > 0 && x < 2) {} }\n",
                "function probe_0() {}\n",
            ),
            (
                "c",
                "void probe_0(int x) { if (x > 0 && x < 2) {} }\n",
                "void probe_0(void) {}\n",
            ),
            (
                "go",
                "package p\nfunc probe_0(x int) { if x > 0 && x < 2 {} }\n",
                "package p\nfunc probe_0() {}\n",
            ),
        ] {
            let name = format!("probe_{i}");
            let text = if i < 100 { guarded } else { plain }.replace("probe_0", &name);
            bytes += text.len();
            std::fs::write(root.join(format!("{name}.{ext}")), text).unwrap();
        }
    }
    bytes
}

fn measure(
    root: &Path,
    cache: &mut Cache,
    scope: ScanScope,
    matching: usize,
    constant: usize,
) -> Duration {
    let prior: HashMap<_, _> = cache.iter().map(|(p, a)| (p.clone(), a.digest)).collect();
    let agent = matches!(scope, ScanScope::Agent(_));
    let start = Instant::now();
    let sample = if agent {
        let coverage = WorkspaceCoverage {
            scope: scope.clone(),
            ..Default::default()
        };
        check_scope(
            root,
            std::iter::once(Ok(root.join(TARGET))),
            cache,
            coverage,
            |_| true,
        )
    } else {
        check(
            root,
            crate::file_watcher::startup_files(root, Vec::new()),
            cache,
            |_| true,
        )
    }
    .unwrap();
    assert!(unchanged(root, cache, None));
    let elapsed = start.elapsed();

    let c = sample.coverage;
    let (files, guards, languages) = if agent { (1, 1, 1) } else { (1000, 500, 5) };
    assert_eq!(c.scope, scope);
    if agent {
        assert_eq!(c.paths, [TARGET]);
    }
    assert_eq!((c.visited, c.parsed, cache.len()), (files, files, files));
    assert_eq!(
        (c.guard_files, c.guards, c.languages.len()),
        (guards, guards, languages)
    );
    assert_eq!(c.constant, constant);
    assert!(!c.truncated && c.issues.is_empty());
    let record = sample.record.unwrap();
    assert_eq!(record.total_properties, guards);
    assert_eq!(record.inputs.len(), guards);
    assert!(record.certificate.is_some());
    assert_eq!(
        record.verdict,
        if constant == 0 {
            VerificationVerdict::Verified
        } else {
            VerificationVerdict::Counterexample
        }
    );
    // Compare path + digest outside the timer. All fixture entries parsed
    // completely, so matching inputs are eligible for analysis reuse.
    assert_eq!(
        cache
            .iter()
            .filter(|(p, a)| prior.get(*p) == Some(&a.digest))
            .count(),
        matching
    );
    elapsed
}

#[test]
#[ignore = "local saved-source benchmark"]
fn saved_scan_benchmark() {
    const REPEATS: usize = 7;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let bytes = fixture(&root);
    let path = root.join(TARGET);
    let agent = || ScanScope::Agent("fixture".into());
    let revised = GOOD.replace("x < 2", "x < 3");
    let mut runs = Vec::new();
    for _ in 0..REPEATS {
        std::fs::write(&path, GOOD).unwrap();
        // Mirror the worker’s independent caches for workspace and agent scans.
        let mut cache = Cache::new();
        let mut agent_cache = Cache::new();
        let cold = measure(&root, &mut cache, ScanScope::Workspace, 0, 0);
        let warm = measure(&root, &mut cache, ScanScope::Workspace, 1000, 0);
        std::fs::write(&path, BAD).unwrap();
        let edited = measure(&root, &mut cache, ScanScope::Workspace, 999, 1);
        std::fs::write(&path, GOOD).unwrap();
        let first_agent = measure(&root, &mut agent_cache, agent(), 0, 0);
        std::fs::write(&path, &revised).unwrap();
        let agent_edit = measure(&root, &mut agent_cache, agent(), 0, 0);
        let agent_warm = measure(&root, &mut agent_cache, agent(), 1, 0);
        let after_agent = measure(&root, &mut cache, ScanScope::Workspace, 999, 0);
        runs.push([
            cold,
            warm,
            edited,
            first_agent,
            agent_edit,
            agent_warm,
            after_agent,
        ]);
    }
    println!(
        "1,000 files / {bytes} bytes / 500 conditions / 5 languages, median of {REPEATS} runs"
    );
    println!("Includes discovery (workspace), hashing, analysis, report and revalidation. Cold = empty analysis cache, OS cache uncontrolled.");
    for (i, label) in [
        "Workspace cold",
        "Workspace warm",
        "Workspace one edit",
        "Agent edit after workspace",
        "Agent one edit",
        "Agent unchanged",
        "Workspace after agent",
    ]
    .iter()
    .enumerate()
    {
        runs.sort_unstable_by_key(|run| run[i]);
        println!("{label:<28} {:?}", runs[REPEATS / 2][i]);
    }
}
