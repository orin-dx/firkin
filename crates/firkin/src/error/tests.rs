use super::*;

#[test]
fn unknown_key_formats_suggestion() {
    let with_suggestion = FirkinError::UnknownConfigKey {
        path: Utf8PathBuf::from("firkin.toml"),
        key: "type_formats".to_owned(),
        suggestion: Some("type_format".to_owned()),
    };
    assert_eq!(
        with_suggestion.to_string(),
        "unknown config key `type_formats` in firkin.toml; did you mean `type_format`?"
    );

    let without_suggestion = FirkinError::UnknownConfigKey {
        path: Utf8PathBuf::from("firkin.toml"),
        key: "zzz".to_owned(),
        suggestion: None,
    };
    assert_eq!(without_suggestion.to_string(), "unknown config key `zzz` in firkin.toml");
}

#[test]
fn io_error_converts_via_from() {
    let io_err = FileIoError::read("/tmp/missing.ts", std::io::Error::other("not found"));
    let err: FirkinError = io_err.into();
    assert_eq!(err.to_string(), "failed to read /tmp/missing.ts: not found");
}
