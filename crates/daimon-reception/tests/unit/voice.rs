use super::*;

/// A WAV of one second: silence, or a tone.
pub(crate) fn wav(loud: bool) -> Vec<u8> {
    let samples = (0..16_000_i16).map(|i| if loud { (i % 64) * 200 } else { 0 });
    let data: Vec<u8> = samples.flat_map(i16::to_le_bytes).collect();
    let size = u32::try_from(data.len()).unwrap();
    let mut out = b"RIFF".to_vec();
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend([1_u16, 1].map(u16::to_le_bytes).concat());
    out.extend([16_000_u32, 32_000].map(u32::to_le_bytes).concat());
    out.extend([2_u16, 16].map(u16::to_le_bytes).concat());
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    out.extend(data);
    out
}

fn hears(script: &str) -> Hears {
    Hears {
        command: ["sh", "-c", script, "sh"].map(str::to_owned).to_vec(),
        timeout_seconds: 20,
    }
}

#[tokio::test]
async fn a_recording_is_written_down_once_something_is_heard_in_it() {
    let writes = hears("test -s \"$1\" && echo '{\"text\": \" Hola \"}'");
    assert_eq!(writes.words(&wav(true)).await.unwrap(), "Hola");
    for bytes in [wav(false), b"no sound".to_vec()] {
        let no = writes.words(&bytes).await;
        assert!(matches!(no, Err(Mute::Told(_))), "{no:?}");
    }
    for says in [
        "exit 1",
        "echo no",
        "echo '{\"text\": \"\"}'",
        "echo '{\"text\": \"a\", \"final\": false}'",
        "echo '{\"text\": \"a\", \"partial\": true}'",
    ] {
        let no = hears(says).words(&wav(true)).await;
        assert!(matches!(no, Err(Mute::Failed(_))), "{says}: {no:?}");
    }
}

#[test]
fn another_voice_is_never_taken_for_the_one_that_is_asked() {
    let one = |names: &[&str]| Reads {
        command: Vec::new(),
        voices: names.iter().map(|n| ((*n).into(), "/r".into())).collect(),
        voice: "local".into(),
        timeout_seconds: 1,
    };
    let two = one(&["local", "openai"]);
    assert_eq!(two.named(None), Some("local"));
    assert_eq!(two.named(Some("openai")), Some("openai"));
    assert_eq!(two.named(Some("gemini")), None);
    assert_eq!(two.other("local"), Some("openai"));
    assert_eq!(one(&["local"]).other("local"), None);
}
