//! A finalized voice clip becomes one attributed input; slow ASR holds no dispatcher.

#[cfg(test)]
mod tests {

    #[test]
    fn telegram_voice_duration_is_read_and_older_originals_still_parse() {
        let declared: crate::telegram::Voice =
            serde_json::from_str(r#"{"file_id":"f","mime_type":"audio/ogg","duration":192}"#)
                .unwrap();
        assert_eq!(declared.duration, Some(192));
        let retained: crate::telegram::Voice =
            serde_json::from_str(r#"{"file_id":"f","mime_type":"audio/ogg"}"#).unwrap();
        assert_eq!(retained.duration, None);
        assert_eq!(
            serde_json::to_string(&retained).unwrap(),
            r#"{"file_id":"f","mime_type":"audio/ogg"}"#
        );
    }
}
