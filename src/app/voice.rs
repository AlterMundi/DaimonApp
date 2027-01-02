//! A finalized voice clip becomes one attributed input; slow ASR holds no dispatcher.
use super::*;

tokio::task_local! {
    // Each stop identifies one exact owned execution, its turn included. Never look up a newer current turn
    // when a delayed transcript finally identifies its destination.
    pub(super) static INTERRUPT_TARGETS: HashMap<SessionKey, stop_orders::TurnStop>;
}

/// What `target` ran when the input entered, unless it already ended. The
/// outer `None`: this input captured no executions.
pub(super) fn captured_stop(target: SessionKey) -> Option<Option<stop_orders::TurnStop>> {
    INTERRUPT_TARGETS
        .try_with(|targets| {
            targets
                .get(&target)
                .filter(|stop| !stop.is_cancelled())
                .cloned()
        })
        .ok()
}

pub(super) async fn snapshot(app: &App) -> HashMap<SessionKey, stop_orders::TurnStop> {
    app.workers
        .lock()
        .await
        .iter()
        .filter_map(|(key, worker)| {
            worker
                .cancel
                .lock()
                .expect("cancel mutex poisoned")
                .clone()
                .map(|stop| (*key, stop))
        })
        .collect()
}

pub(super) async fn handle(
    app: &App,
    message: &Message,
    human: i64,
    direct_attachment: bool,
) -> Result<bool> {
    let Some(config) = app.shared.config.voice.clone() else {
        return Ok(false);
    };
    let Some(profile) = &app.shared.config.interaction else {
        return Ok(false);
    };
    let key = SessionKey::new(message.chat.id, message.message_thread_id);
    let portable_topic = routing::portable_topic(&app.shared, key).is_some();
    let selected = if portable_topic {
        direct_attachment
    } else {
        profile.telegram_ingress && key == profile.entry()
    };
    if !selected || human != profile.human_id || message.voice.is_none() {
        return Ok(false);
    }
    // A clip longer than Gateway ASR accepts goes to a Claude destination as
    // its original file, the way a Codex topic always received voice: the
    // model transcribes it with its own tools instead of the clip being held.
    if beyond_gateway_asr(message.voice.as_ref()) && claude_destination(app, key, portable_topic) {
        return Ok(false);
    }
    let update = HUMAN_UPDATE_ID
        .try_with(|id| *id)
        .context("Voice lacks retained ingress")?;
    if message.text.is_some()
        || message.caption.is_some()
        || !message.photo.is_empty()
        || message.document.is_some()
        || message.audio.is_some()
        || message.video.is_some()
        || message.sticker.is_some()
    {
        app.shared.store.finish_update_dispatch(update, false)?;
        routing::notice(app.shared.clone(),origin(message),"This voice adapter accepts one voice clip without mixed attachments or a caption. The original input is retained without dispatch.".into());
        return Ok(true);
    }
    let permit = match app.shared.voice_preparations.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            app.shared.store.finish_update_dispatch(update, false)?;
            routing::notice(app.shared.clone(),origin(message),"Voice preparation is full. This original clip is retained without transcription or dispatch; text controls remain available.".into());
            return Ok(true);
        }
    };
    let interruption_targets = snapshot(app).await;
    app.ensure_session(key, human)?;
    app.shared
        .store
        .voice_begin(update, key, human, portable_topic)?;
    let app = app.clone();
    let message = message.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let preparation=INTERRUPT_TARGETS.scope(interruption_targets,HUMAN_UPDATE_ID.scope(update,async {
            let source=message.voice.as_ref().context("Missing original voice")?;
            let database=app.shared.config.db_path.clone();
            let reservation=tokio::task::spawn_blocking(move || crate::voice::reserve_telegram_download(&database)).await??;
            let attachment=app.download_attachment_bounded(&source.file_id,Some("voice.ogg"),source.mime_type.as_deref(),AttachmentKind::Voice,&reservation.directory,Some(crate::voice::MAX_BYTES as u64)).await?;
            drop(reservation);
            let(text,proof)=write_down(&app,&config.select_profile(config.default_transcription_profile.as_deref())?,&attachment.path,Some(&source.file_id),None,None).await?;
            if app.maintenance_writer_held(&message,human,Some(&text)).await? {bail!("Voice source held during preparation");}
            app.shared.store.voice_commit(update,human,&text,&proof)?;
            // A Claude destination also receives the original clip, retained
            // as a conversation file beside its transcript, as a photo or
            // document is. Retention failure keeps the transcript delivery.
            let original = if claude_destination(&app, key, portable_topic) {
                retain_original_clip(&app, &attachment, update, &proof.audio_sha256).await
            } else {
                Vec::new()
            };
            let cleanup_path=attachment.path.clone();
            let cleanup_hash=proof.audio_sha256.clone();
            tokio::task::spawn_blocking(move || {
                if crate::voice::retire_transcribed_clip(&cleanup_path,&cleanup_hash).is_err() {
                    tracing::warn!("Committed voice download cleanup deferred");
                }
            });
            routing::notice(app.shared.clone(),origin(&message),format!("Automatic voice transcript:\n{}",text.chars().take(1800).collect::<String>()));
            if portable_topic {
                return routing::admit_portable_voice(&app, &message, update, key, &text, proof, original).await;
            }
            // A Claude-served general admits the committed transcript through
            // its Claude route with the clip's proof; Codex stays below.
            if super::general::claude(&app.shared, key).is_some() {
                let voice = crate::store::ConversationVoice {
                    transcription_profile: None,
                    avatar_interrupt: None,
                    late: None,
                    preserve_original: None,
                    audio_sha256: proof.audio_sha256.clone(),
                    mime: "audio/ogg".into(),
                    capture_stop: None,
                    transcription: Some(proof),
                };
                return super::conversation_inputs::submit_general_telegram_original(&app, human, update, &text, original, Some(voice)).await.map(|_| ());
            }
            if routing::handle(&app,&message,human,&text).await? {return Ok(());}
            // Voice bypasses the general slash-command dispatcher. Routing/status
            // and scoped controls above retain their existing trusted path; other
            // content reaches the dialogue with explicit machine provenance.
            if !app.ensure_codex_authenticated(message.chat.id,message.message_thread_id).await? {bail!("Native authentication unavailable");}
            let rendered=format!("[Committed voice input]\nOriginal ingress update: {update}\nProvenance: {}\nAn older ingress remains older even if transcription finished after later text. This is an automatic interpretation of the original human clip; clarify uncertain hearing.\n\n{}",serde_json::to_string(&proof)?,text);
            if app.try_steer_active_turn(key,human,&rendered).await? {return Ok(());}
            app.enqueue_turn(TurnRequest{session_key:key,from_user_id:human,prompt:rendered,runtime_instructions:None,attachments:vec![],review_mode:None,override_search_mode:None},&message.chat.kind).await
        }));
        let result = tokio::select! {
            biased;
            _ = app.shared.voice_shutdown.cancelled() => Err(anyhow!("Voice preparation cancelled for listener restart")),
            result = preparation => result,
        };
        if let Err(error) = &result {
            tracing::warn!(update, error = %format!("{error:#}"), "Voice preparation or admission unconfirmed");
            let _ = app.shared.store.voice_fail(update);
            let cannot = crate::voice::VoiceFailureCause::from_error(error)
                .is_some_and(|cause| cause.failed().not_started);
            routing::notice(app.shared.clone(),origin(&message),if cannot {"The program that transcribes voice cannot run on this host right now: this clip was not transcribed, and the next ones will not be until it is repaired. The original input remains recorded. Text controls remain available."} else {"Voice preparation or admission is unconfirmed. The original input and any committed transcript remain recorded; no automatic retry was made. Text controls remain available."}.into());
        } else {
            let _ = app.shared.store.voice_finish_dispatch(update);
        }
    });
    Ok(true)
}

/// Has a clip written down by the configured command. One that could not begin,
/// with no provider called, is tried again a few times, each later than the
/// last (#2199); any other failure is told as it is, and only a person asks again.
pub(super) async fn write_down(
    app: &App,
    config: &crate::voice::VoiceConfig,
    path: &std::path::Path,
    telegram_file_id: Option<&str>,
    capture_id: Option<&str>,
    expected_sha256: Option<&str>,
) -> Result<(String, crate::voice::TranscriptSource)> {
    use crate::voice::VoiceFailureCause as Cause;
    let mut tries = 0;
    loop {
        tries += 1;
        let written = crate::voice::transcribe_committed(
            config,
            path,
            telegram_file_id,
            capture_id,
            expected_sha256,
        )
        .await;
        let error = match written {
            Ok(written) => {
                if !config.only_reads {
                    transcriber_works(app, true);
                }
                return Ok(written);
            }
            Err(error) => error,
        };
        let Some(cause) = Cause::from_error(&error) else {
            return Err(error);
        };
        if cause.failed().not_started {
            transcriber_works(app, false);
        }
        let Some(wait) = cause.failed().again_after(tries) else {
            if tries == 1 {
                return Err(error);
            }
            let tries = Some(tries);
            return Err(error.context(Cause { tries, ..cause }));
        };
        tracing::warn!(class=?cause.class, exit_status=?cause.exit_status, tries, wait_seconds=wait.as_secs(),
            "The transcription command could not begin and no provider was called; it is tried again");
        tokio::time::sleep(wait / if cfg!(test) { 1000 } else { 1 }).await;
    }
}

/// Whether the command can begin on this host, for the one alert of all its
/// failures: in the flag store, where the entries of the core say it too, or
/// straight into the alerts where there is none.
fn transcriber_works(app: &App, works: bool) {
    let shared = &app.shared;
    let said = shared
        .engine_flag
        .transcriber_works(works)
        .and_then(
            |said| match shared.config.alert_service().filter(|_| !said) {
                Some(service) => {
                    let now = Utc::now();
                    let since = (!works).then(|| now.timestamp_millis().unsigned_abs());
                    (shared.store).transcriber_alert(since, service, now.timestamp())
                }
                None => Ok(()),
            },
        );
    if let Err(error) = said {
        tracing::warn!("Whether voice can be written down here is not noted: {error:#}");
    }
    if !works {
        shared.alerts_wakeup.notify_one();
    }
}

fn claude_destination(app: &App, key: SessionKey, portable_topic: bool) -> bool {
    if portable_topic {
        routing::portable_topic(&app.shared, key)
            .is_some_and(|(engine, _)| engine == crate::interaction::ForegroundEngine::Claude)
    } else {
        super::general::claude(&app.shared, key).is_some()
    }
}

/// Telegram declares a voice clip's length; one over the Gateway ASR bound
/// would only be refused after download, so it is known before preparation.
fn beyond_gateway_asr(voice: Option<&crate::telegram::Voice>) -> bool {
    voice
        .and_then(|voice| voice.duration)
        .is_some_and(|seconds| seconds > crate::voice::MAX_SECONDS as u64)
}

/// The committed clip's original bytes as one retained conversation file, or
/// none when they could not be retained (the transcript still goes ahead).
async fn retain_original_clip(
    app: &App,
    download: &LocalAttachment,
    update: i64,
    audio_sha256: &str,
) -> Vec<crate::files::FileReference> {
    #[cfg(unix)]
    {
        let database = app.shared.config.db_path.clone();
        let download = download.clone();
        let digest = audio_sha256.to_owned();
        match tokio::task::spawn_blocking(move || {
            crate::voice::retain_telegram_clip(&database, &download, update, &digest)
        })
        .await
        {
            Ok(Ok(reference)) => vec![reference],
            _ => {
                tracing::warn!(
                    update,
                    "Voice original was not retained; the transcript goes alone"
                );
                Vec::new()
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (app, download, update, audio_sha256);
        Vec::new()
    }
}

fn origin(message: &Message) -> crate::interaction::ReturnRoute {
    crate::interaction::ReturnRoute {
        chat_id: message.chat.id,
        thread_id: message.message_thread_id.unwrap_or(0),
        message_id: Some(message.message_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(duration: Option<u64>) -> crate::telegram::Voice {
        crate::telegram::Voice {
            file_id: "f".into(),
            mime_type: Some("audio/ogg".into()),
            duration,
        }
    }

    #[test]
    fn only_a_declared_clip_over_the_asr_bound_bypasses_gateway_asr() {
        assert!(!beyond_gateway_asr(None));
        assert!(!beyond_gateway_asr(Some(&clip(None))));
        assert!(!beyond_gateway_asr(Some(&clip(Some(120)))));
        assert!(beyond_gateway_asr(Some(&clip(Some(121)))));
        assert!(beyond_gateway_asr(Some(&clip(Some(192)))));
    }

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
