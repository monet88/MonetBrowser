// Download the MCP server bundle from MonetBrowser GitHub Releases into a
// user-chosen folder. The app does NOT run or manage it — the user installs
// deps + registers it with their MCP client themselves (see mcp/README.md).

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// GitHub Releases URL for the pre-packed MCP server tarball.
const MCP_ARCHIVE_URL: &str =
    "https://github.com/monet88/MonetBrowser/releases/latest/download/monetbrowser-mcp.tar.gz";

/// Top-level directory inside the tarball that wraps the actual files.
const MCP_TOP_DIR: &str = "MonetBrowser-MCP";

/// Download the MCP server into `<dir>/mcp` and return that path.
pub async fn download_mcp(dir: &Path) -> Result<PathBuf> {
    let dest = dir.join("mcp");
    let bytes = reqwest::get(MCP_ARCHIVE_URL)
        .await
        .context("download MCP archive")?
        .error_for_status()
        .context("MCP archive request failed")?
        .bytes()
        .await
        .context("read MCP archive")?;

    unpack_mcp_tarball(&bytes, &dest)?;
    Ok(dest)
}

fn unpack_mcp_tarball(bytes: &[u8], dest: &Path) -> Result<()> {
    let gz = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(gz);
    std::fs::create_dir_all(dest)?;
    let mut extracted = 0usize;

    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        // Strip the single top-level wrapper dir ("MonetBrowser-MCP/") so files
        // land directly under dest/.
        let rel: PathBuf = path
            .strip_prefix(MCP_TOP_DIR)
            .unwrap_or(&path)
            .to_path_buf();
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(&rel);
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&out)?;
        } else {
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            entry.unpack(&out)?;
            extracted += 1;
        }
    }
    if extracted == 0 {
        anyhow::bail!("MCP archive contained no files (release bundle is empty?)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;

    #[test]
    fn unpack_mcp_tarball_strips_monetbrowser_mcp_top_dir() {
        let root = crate::store::test_root("mcp-unpack");
        let dest = root.path.join("mcp");

        let mut tar_gz = Vec::new();
        {
            let enc = GzEncoder::new(&mut tar_gz, Compression::default());
            let mut ar = tar::Builder::new(enc);
            for (name, body) in [
                ("MonetBrowser-MCP/index.js", b"console.log('monet');" as &[u8]),
                ("MonetBrowser-MCP/package.json", br#"{"name":"monetbrowser-mcp"}"#),
            ] {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(body.len() as u64);
                hdr.set_mode(0o644);
                hdr.set_cksum();
                ar.append_data(&mut hdr, name, body).unwrap();
            }
            ar.finish().unwrap();
        }

        unpack_mcp_tarball(&tar_gz, &dest).unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("index.js")).unwrap(), "console.log('monet');");
        assert_eq!(std::fs::read_to_string(dest.join("package.json")).unwrap(), r#"{"name":"monetbrowser-mcp"}"#);
        assert!(!dest.join(MCP_TOP_DIR).exists());
    }
}
