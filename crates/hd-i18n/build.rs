use std::{collections::BTreeMap, env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=locales/ru.json");
    let messages: BTreeMap<String, String> = serde_json::from_str(
        &fs::read_to_string("locales/ru.json").expect("read Russian translations"),
    ).expect("Russian translations must map English messages to strings");
    let mut source = String::from("fn russian(message: &str) -> Option<&'static str> { Some(match message {\n");
    for (english, russian) in &messages {
        assert!(!russian.trim().is_empty(), "empty translation: {english}");
        source.push_str(&format!("{english:?} => {russian:?},\n"));
    }
    source.push_str("_ => return None,\n}) }\n");
    // Generate literal format arms so Rust checks each translated format string and its arguments.
    // Named captures are passed explicitly at call sites, preserving macro hygiene.
    source.push_str("#[macro_export]\nmacro_rules! tr_format {\n");
    for (english, russian) in &messages {
        if english.contains('{') && !english.contains('\u{4}') {
            source.push_str(&format!(
                "({english:?} $($args:tt)*) => {{ if $crate::language() == $crate::Language::Russian {{ format!({russian:?} $($args)*) }} else {{ format!({english:?} $($args)*) }} }};\n"
            ));
        }
    }
    source.push_str("($message:literal $($args:tt)*) => { format!($message $($args)*) };\n}\n");
    fs::write(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("messages.rs"), source)
        .expect("write compiled translations");
}
