//! Markdown as Telegram shows it: the renderer is shared with the new core's
//! entry (`crates/daimon-telegram-text`).

pub use daimon_telegram_text::{plain, render_markdown_to_html, split_text};
