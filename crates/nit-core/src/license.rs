//! Both installers can copy just the executables. Keep the notices available offline.
use std::io::{self, Write};

/// Write the project terms, source location and bundled notices without starting nit.
pub fn write(mut out: impl Write) -> io::Result<()> {
    if let Some(revision) = option_env!("NIT_SOURCE_REVISION") {
        writeln!(out, "Source code and build scripts")?;
        writeln!(
            out,
            "https://github.com/asheux/nit/archive/{revision}.tar.gz\n"
        )?;
    }
    writeln!(out, "{}", include_str!("../../../NOTICE"))?;
    writeln!(out, "{}", include_str!("../../../LICENSE"))?;
    write!(out, "{}", include_str!("../../../THIRD-PARTY.txt"))
}
