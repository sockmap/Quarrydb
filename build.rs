use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn collect(folder: &Path, prefix: &str, entries: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for item in fs::read_dir(folder)? {
        let item = item?;
        let name = format!("{prefix}/{}", item.file_name().to_string_lossy());
        if item.file_type()?.is_dir() {
            collect(&item.path(), &name, entries)?;
        } else {
            entries.push((name, item.path()));
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let folder = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?)
        .join("ui")
        .join("dist");
    let mut entries = Vec::new();
    if folder.join("index.html").is_file() {
        collect(&folder, "", &mut entries)?;
    }
    entries.sort();
    let mut code = format!("static ASSETS: [(&str, &[u8]); {}] = [\n", entries.len());
    for (name, path) in &entries {
        code.push_str(&format!("    ({name:?}, include_bytes!({path:?})),\n"));
    }
    code.push_str("];\n");
    fs::write(PathBuf::from(env::var("OUT_DIR")?).join("assets.rs"), code)?;
    writeln!(io::stdout(), "cargo:rerun-if-changed=ui/dist")?;
    Ok(())
}
