use super::support::{is_message_thread_not_found, should_drop_telegram_rate_limited_send};
use super::*;

impl App {
    pub(super) async fn send_status(
        &self,
        chat_id: i64,
        thread_id: Option<i64>,
        markdown: &str,
    ) -> Result<()> {
        let html = render_markdown_to_html(markdown);
        match self
            .shared
            .telegram
            .send_message(SendMessage::html(chat_id, thread_id, html))
            .await
        {
            Ok(_) => Ok(()),
            Err(error) => {
                if should_drop_telegram_rate_limited_send(&error) {
                    tracing::warn!("dropping status send due to Telegram rate limit");
                    return Ok(());
                }
                if self
                    .retry_status_without_missing_thread(chat_id, thread_id, markdown, &error)
                    .await?
                {
                    return Ok(());
                }
                let fallback = html_escape::encode_safe(markdown).to_string();
                match self
                    .shared
                    .telegram
                    .send_message(SendMessage::html(chat_id, thread_id, fallback))
                    .await
                {
                    Ok(_) => {}
                    Err(fallback_error)
                        if should_drop_telegram_rate_limited_send(&fallback_error) =>
                    {
                        tracing::warn!("dropping fallback status send due to Telegram rate limit");
                    }
                    Err(fallback_error) => {
                        return Err(fallback_error).with_context(|| {
                            format!("failed to send status after html fallback: {error:#}")
                        });
                    }
                }
                Ok(())
            }
        }
    }

    pub(super) async fn send_plain_status(
        &self,
        chat_id: i64,
        thread_id: Option<i64>,
        text: &str,
    ) -> Result<()> {
        for chunk in split_text(text, self.shared.config.max_text_chunk) {
            let html = html_escape::encode_safe(&chunk).to_string();
            self.send_html_status(chat_id, thread_id, &html, Some(&chunk))
                .await?;
        }
        Ok(())
    }

    pub(super) async fn send_html_status(
        &self,
        chat_id: i64,
        thread_id: Option<i64>,
        html: &str,
        fallback_text: Option<&str>,
    ) -> Result<()> {
        match self
            .shared
            .telegram
            .send_message(SendMessage::html(chat_id, thread_id, html.to_string()))
            .await
        {
            Ok(_) => Ok(()),
            Err(error) => {
                if should_drop_telegram_rate_limited_send(&error) {
                    tracing::warn!("dropping html status send due to Telegram rate limit");
                    return Ok(());
                }
                let fallback = fallback_text.unwrap_or_default();
                if self
                    .retry_status_without_missing_thread(chat_id, thread_id, fallback, &error)
                    .await?
                {
                    return Ok(());
                }
                let fallback = html_escape::encode_safe(fallback).to_string();
                match self
                    .shared
                    .telegram
                    .send_message(SendMessage::html(chat_id, thread_id, fallback))
                    .await
                {
                    Ok(_) => Ok(()),
                    Err(fallback_error)
                        if should_drop_telegram_rate_limited_send(&fallback_error) =>
                    {
                        tracing::warn!("dropping fallback html status due to Telegram rate limit");
                        Ok(())
                    }
                    Err(fallback_error) => Err(fallback_error).with_context(|| {
                        format!("failed to send html status after fallback: {error:#}")
                    }),
                }
            }
        }
    }

    pub(super) async fn retry_status_without_missing_thread(
        &self,
        chat_id: i64,
        thread_id: Option<i64>,
        markdown: &str,
        error: &anyhow::Error,
    ) -> Result<bool> {
        let Some(thread_id) = thread_id.filter(|value| *value != 0) else {
            return Ok(false);
        };
        if !is_message_thread_not_found(error) {
            return Ok(false);
        }
        self.record_topic_missing_in_telegram(
            SessionKey::new(chat_id, Some(thread_id)),
            "send: message thread not found",
        );
        let fallback = html_escape::encode_safe(markdown).to_string();
        self.shared
            .telegram
            .send_message(SendMessage::html(chat_id, None, fallback))
            .await?;
        Ok(true)
    }
}
