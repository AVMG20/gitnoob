//! Dev-only visual check (OWNER: integrator). Build with `--features screenshot` and run with
//! `GITNOOB_SCREENSHOT=/path/out.png [GITNOOB_SCREENSHOT_DELAY_MS=3000]`: renders the window
//! offscreen to a PNG after the delay and quits. No screen-recording permission needed.
use gpui::*;

pub fn after_open<V: 'static + Render>(task: Task<anyhow::Result<WindowHandle<V>>>, cx: &mut App) {
    let Some(path) = std::env::var_os("GITNOOB_SCREENSHOT") else {
        task.detach();
        return;
    };
    let delay = std::env::var("GITNOOB_SCREENSHOT_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(3000u64);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let handle = match task.await {
            Ok(h) => h,
            Err(e) => {
                eprintln!("screenshot: window failed: {e:#}");
                return;
            }
        };
        cx.background_executor().timer(std::time::Duration::from_millis(delay)).await;
        // Draw a fresh frame here: a window that is hidden or covered stops drawing on its own,
        // and `render_to_image` captures the last drawn frame (core agent: fixed stale shots).
        let result = cx.update_window(handle.into(), |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let _ = result;
        cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
        let shot = cx.update_window(handle.into(), |_, window, cx| {
            // Again: whatever the first draw started (a deferred dialog, late data) is in this one.
            window.draw(cx).clear(cx);
            capture(window)
        });
        match shot {
            Ok(Ok(())) => {}
            Ok(Err(e)) | Err(e) => eprintln!("screenshot: {e:#}"),
        }
        let _ = (&path,);
        cx.update(|cx| cx.quit());
    })
    .detach();

    #[cfg(feature = "screenshot")]
    fn capture(window: &mut Window) -> anyhow::Result<()> {
        let path = std::env::var_os("GITNOOB_SCREENSHOT").unwrap();
        let img = window.render_to_image()?;
        img.save(&path)?;
        eprintln!("screenshot: saved {}", std::path::Path::new(&path).display());
        Ok(())
    }
    #[cfg(not(feature = "screenshot"))]
    fn capture(_window: &mut Window) -> anyhow::Result<()> {
        anyhow::bail!("build with --features screenshot")
    }
}
