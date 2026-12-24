//! Desktop tools that stay here: look_screen.
//!
//! The rest of the desktop (windows, clipboard, now playing, volume, ...) is irori's own AI tools
//! (`irori.*`, see `tools`). look_screen stays because the picture is taken by the panel: it asks
//! (`capture` event), the panel knows the monitor, hides itself first (or leaves itself out
//! while pinned) and runs grim; this side only reads the JPEG it wrote. Read-only, so no approval.

use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use gotoku::tool::{function, Output, Tool};
use gotoku::Part;
use serde_json::{json, Value};

use crate::proto::Io;
use crate::Turn;

/// look_screen calls allowed per turn.
pub const MAX_LOOKS: usize = 3;

pub fn tools(io: Io, look: bool) -> Vec<Box<dyn Tool<Turn>>> {
    let mut v: Vec<Box<dyn Tool<Turn>>> = Vec::new();
    if look {
        v.push(Box::new(LookScreen { io, looks: AtomicUsize::new(0) }));
    }
    v
}

pub struct LookScreen {
    io: Io,
    /// Calls so far.
    looks: AtomicUsize,
}

#[async_trait]
impl Tool<Turn> for LookScreen {
    fn schema(&self) -> Value {
        function(
            "look_screen",
            "Take a screenshot; you see the picture right after the result, in the next message. Use it when the question is about what is on the screen \
             (an error, a window, a page) and you cannot answer from the text alone. `what`: \"window\" \
             (default, the focused window) or \"screen\" (the whole focused monitor). At most 3 per turn.",
            json!({"what": {"type": "string", "enum": ["window", "screen"]}}),
            &[],
        )
    }
    async fn call(&self, _: &mut Turn, args: Value) -> Result<Output> {
        let what = match args["what"].as_str().unwrap_or("window") {
            w @ ("window" | "screen") => w,
            other => bail!("what must be window or screen, got {other:?}"),
        };
        if self.looks.fetch_add(1, Ordering::Relaxed) >= MAX_LOOKS {
            bail!("you already looked {MAX_LOOKS} times this turn: answer with what you saw");
        }
        let ans = self.io.ask(json!({"ev": "capture", "what": what})).await?;
        if let Some(e) = ans["error"].as_str() {
            bail!("screenshot failed: {e}");
        }
        let path = ans["path"].as_str().ok_or_else(|| anyhow!("screenshot failed: no file"))?;
        let bytes = tokio::fs::read(path).await.with_context(|| format!("reading {path}"))?;
        let _ = tokio::fs::remove_file(path).await;
        Ok(Output { images: vec![Part::image("image/jpeg", &bytes)], ..json!({"ok": true, "what": what, "window": ans["window"]}).into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn look_screen_is_capped_and_reads_the_panels_file() {
        let (w, _r) = tokio::io::duplex(1 << 16);
        let io = Io::new(w);
        let dir = std::env::temp_dir().join(format!("irori-agent-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shot = dir.join("shot.jpg");
        std::fs::write(&shot, b"jpeg").unwrap();
        let (mut feed, inp) = tokio::io::duplex(4096);
        let reader = io.clone();
        tokio::spawn(async move { reader.read_answers(tokio::io::BufReader::new(inp)).await });
        let answer = format!("{{\"id\":\"q1\",\"path\":{}}}\n", serde_json::to_string(shot.to_str().unwrap()).unwrap());
        tokio::io::AsyncWriteExt::write_all(&mut feed, answer.as_bytes()).await.unwrap();

        let mut t = Turn::default();
        let look = LookScreen { io, looks: AtomicUsize::new(MAX_LOOKS - 1) };
        let out = look.call(&mut t, json!({})).await.unwrap();
        assert_eq!(out.images.len(), 1);
        assert!(!shot.exists(), "the screenshot is removed after reading");
        assert!(look.call(&mut t, json!({})).await.unwrap_err().to_string().contains("already looked"));
    }
}
