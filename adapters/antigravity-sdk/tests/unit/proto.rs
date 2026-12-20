use super::*;

#[test]
fn input_config_names_the_storage_and_the_client() {
    let m = input_config("/s");
    assert_eq!(&m[..4], &[0x0a, 2, b'/', b's']);
    assert_eq!(m[4], 0x22); // field 4, length-delimited
    assert!(m.windows(4).any(|w| w == b"rust"));
}

#[test]
fn output_config_reads_port_and_key_and_skips_the_rest() {
    let mut m = Vec::new();
    put_varint(&mut m, 1 << 3);
    put_varint(&mut m, 41_115);
    put_varint(&mut m, 7 << 3); // an unknown number
    put_varint(&mut m, 5);
    field_str(&mut m, 2, "k3y");
    assert_eq!(output_config(&m), Ok((41_115, "k3y".into())));
    assert!(output_config(&m[..3]).is_err());
    assert!(output_config(&[]).is_err());
}

#[test]
fn framing_round_trips_and_bounds() {
    let mut buf = Vec::new();
    write_framed(&mut buf, b"abc").unwrap();
    assert_eq!(buf, [3, 0, 0, 0, b'a', b'b', b'c']);
    assert_eq!(read_framed(&mut &buf[..], 8).unwrap(), b"abc");
    assert!(read_framed(&mut &buf[..], 2).is_err());
}
