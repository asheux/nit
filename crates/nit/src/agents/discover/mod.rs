mod path;
mod runner;

pub(crate) use path::preferred_path_for_executable;

pub(in crate::agents) use path::find_executable_in_path;
pub(in crate::agents) use runner::isolated_probe;

// `*_cli_available()` helpers were collapsed into `init_agents` once it
// started caching `Option<PathBuf>` for cache invalidation purposes:
// keeping just `find_executable_in_path` avoids resolving each binary
// twice (once for "is it there?" and once for "where is it?").
