use daimon_stream::Reader;

use super::*;

#[test]
fn all_that_is_told_is_known_or_nothing_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("i.sqlite3");
    let lines = r#"{"id":"-1001:8","session":5,"native":"019a-b","store":"/a","name":"A"}
{"id":"160:0","session":null,"store":"/b","name":"B","status":"127.0.0.1:1"}"#;
    assert_eq!(knows(&path, "100", lines.as_bytes()), Ok(2));
    // told again, it is the same
    assert_eq!(knows(&path, "100", lines.as_bytes()), Ok(2));
    let reader = Reader::open(&path, "100").unwrap();
    let all = reader.conversations().unwrap();
    let short: Vec<_> = (all.iter())
        .map(|c| (c.name.as_str(), c.topic.as_deref()))
        .collect();
    // as `a_topic_is_called_as_the_dashboard_does` has it
    let its = Some("a152258b9ffcdb48aefa7183");
    assert_eq!(short, [("A", its), ("B", None)]);

    let wrong = "{\"id\":\"1:2\",\"session\":1,\"store\":\"/c\",\"name\":\"C\"}\n{\"id\":\"x\"}";
    let told = knows(&path, "100", wrong.as_bytes()).unwrap_err();
    assert!(told.starts_with("line 2: "), "{told}");
    assert_eq!(reader.conversations().unwrap(), all);
}
