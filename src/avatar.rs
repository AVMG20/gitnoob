//! Author pictures and initials. OWNER: work agent.
//!
//! `face(name, email, size, cx)` draws a round avatar: the author's picture once the core's
//! `avatar::find` has it (asked once per address per session, on a background thread, cached on
//! disk by the core), else initials on a colour derived from the address. Anyone may call it.
use crate::theme::u;
use base64::Engine as _;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone)]
enum Slot {
    Pending,
    Missing,
    Found(Arc<RenderImage>),
}

#[derive(Default)]
struct Avatars {
    by_email: HashMap<String, Slot>,
}
impl Global for Avatars {}

/// The picture for `email`, starting the lookup the first time. `None` while it is being looked
/// up or when there is none.
pub fn picture(email: &str, cx: &mut App) -> Option<Arc<RenderImage>> {
    let key = email.trim().to_lowercase();
    if key.is_empty() || !crate::state::config(cx).global.show_avatars {
        return None;
    }
    if !cx.has_global::<Avatars>() {
        cx.set_global(Avatars::default());
    }
    if let Some(slot) = cx.global::<Avatars>().by_email.get(&key) {
        return match slot {
            Slot::Found(img) => Some(img.clone()),
            _ => None,
        };
    }
    cx.global_mut::<Avatars>().by_email.insert(key.clone(), Slot::Pending);
    let email = key.clone();
    let svg = cx.svg_renderer();
    let task = crate::state::run(cx, move |s| gitnoob_core::rt::block_on(gitnoob_core::avatar::find(s, &email)).ok().flatten().and_then(|url| decode(&url)).and_then(|img| img.to_image_data(svg).ok()));
    cx.spawn(async move |cx| {
        let found = task.await;
        cx.update(|cx| {
            let slot = match found {
                Some(img) => Slot::Found(img),
                None => Slot::Missing,
            };
            let had = matches!(slot, Slot::Found(_));
            cx.global_mut::<Avatars>().by_email.insert(key, slot);
            if had {
                cx.refresh_windows();
            }
        });
    })
    .detach();
    None
}

/// Whether the lookup for `email` is still running (the graph leaves the letters out meanwhile).
pub fn pending(email: &str, cx: &App) -> bool {
    let key = email.trim().to_lowercase();
    cx.try_global::<Avatars>().and_then(|a| a.by_email.get(&key)).is_some_and(|s| matches!(s, Slot::Pending))
}

fn decode(url: &str) -> Option<Image> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?;
    let format = if meta.contains("png") {
        ImageFormat::Png
    } else if meta.contains("jpeg") || meta.contains("jpg") {
        ImageFormat::Jpeg
    } else if meta.contains("gif") {
        ImageFormat::Gif
    } else if meta.contains("webp") {
        ImageFormat::Webp
    } else if meta.contains("svg") {
        ImageFormat::Svg
    } else {
        sniff(&bytes)?
    };
    Some(Image::from_bytes(format, bytes))
}

/// The image format from the first bytes.
pub fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF8") {
        Some(ImageFormat::Gif)
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else if bytes.starts_with(b"BM") {
        Some(ImageFormat::Bmp)
    } else if bytes.starts_with(&[0, 0, 1, 0]) {
        Some(ImageFormat::Ico)
    } else {
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_lowercase();
        (head.contains("<svg") || head.contains("<?xml")).then_some(ImageFormat::Svg)
    }
}

/// "AB" from "Ada Byron", "ad" from "ada@x", "?" from nothing.
pub fn initials(name: &str, email: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.len() >= 2 {
        let first = words[0].chars().next();
        let last = words[words.len() - 1].chars().next();
        return first.into_iter().chain(last).flat_map(|c| c.to_uppercase()).collect();
    }
    let base = if name.trim().is_empty() { email.split('@').next().unwrap_or("") } else { name.trim() };
    let s: String = base.chars().take(2).collect();
    if s.is_empty() { "?".into() } else { s }
}

/// A stable colour for a person: hue from a hash of the address.
pub fn tint(email: &str) -> Hsla {
    let mut hash: u32 = 0;
    for ch in email.trim().to_lowercase().chars() {
        hash = hash.wrapping_mul(31).wrapping_add(ch as u32);
    }
    hsla((hash % 360) as f32 / 360., 0.42, 0.46, 1.)
}

/// A round face `size` px across (design px, follows zoom).
pub fn face(name: &str, email: &str, size: f32, cx: &mut App) -> Div {
    let picture = picture(email, cx);
    // Small graph nodes leave the letters out while the picture is looked up (no flash of
    // initials); bigger faces show them meanwhile.
    let waiting = picture.is_none() && size < 20. && pending(email, cx);
    let letters = initials(name, email);
    div()
        .flex_none()
        .size(u(size))
        .rounded_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .when(picture.is_none(), |d| d.bg(tint(email)))
        .text_color(gpui::white())
        .text_size(u((size * 0.42).max(7.)))
        .font_weight(FontWeight::SEMIBOLD)
        .line_height(u(size))
        .map(|d| match picture {
            Some(img) => d.child(gpui::img(img).size_full().rounded_full().object_fit(ObjectFit::Cover)),
            None if waiting => d,
            None => d.child(letters),
        })
}

/// Splits `text` so its last `tail` chars never shrink and the head truncates with an ellipsis
/// (long branch names cut in the middle). Use it in a flex row with `min_w_0`.
pub fn mid_truncate(text: &str, tail: usize) -> Div {
    let chars: Vec<char> = text.chars().collect();
    let div_ = div().flex().min_w_0().overflow_hidden().whitespace_nowrap();
    if chars.len() <= tail + 3 {
        return div_.child(div().truncate().child(text.to_string()));
    }
    let head: String = chars[..chars.len() - tail].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    // The head gives way first; when even the tail does not fit it ellipsizes too, instead of
    // spilling out of the box clipped mid-letter.
    div_.child(div().min_w_0().flex_shrink(1000.).truncate().child(head)).child(div().min_w_0().flex_shrink(1.).truncate().child(end))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn initials_work() {
        assert_eq!(initials("Ada Byron", "a@x"), "AB");
        assert_eq!(initials("", "ada@x"), "ad");
        assert_eq!(initials("", ""), "?");
    }
}
