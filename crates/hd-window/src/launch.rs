use serde::{Deserialize, Serialize};
use crate::i18n::Language;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub enum Page { Downloads, Settings }

#[derive(Debug, PartialEq)]
pub struct Watch {
    pub gid: String,
    pub file: usize,
    pub subtitle: Option<usize>,
}

#[derive(Debug, PartialEq)]
pub enum Request {
    Show(Page),
    Add(Vec<String>),
    Choose(String),
    Watch(Watch),
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<(Request, String, Language), &'static str> {
    let mut args = args.into_iter();
    let mut theme = "system".to_owned();
    let mut language = Language::English;
    let mut request = Request::Show(Page::Downloads);
    let mut subtitle = None;
    let index = |s: String| s.parse::<usize>().ok().filter(|n| *n > 0);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--theme" => if let Some(value) = args.next() { theme = value; },
            "--lang" => if let Some(value) = args.next() { language = Language::from_code(&value); },
            "--settings" => request = Request::Show(Page::Settings),
            "--choose" => {
                let gid = args.next().filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or("Missing download ID.")?;
                request = Request::Choose(gid);
            }
            // Everything after --add belongs to the sheet, even a line that looks like a flag.
            "--add" => return Ok((Request::Add(args.collect()), theme, language)),
            "--watch" => {
                let gid = args.next().filter(|s| !s.is_empty()).ok_or("Missing download ID.")?;
                let file = args.next().and_then(index).ok_or("Missing file number.")?;
                request = Request::Watch(Watch { gid, file, subtitle: None });
            }
            "--subtitle" => subtitle = args.next().and_then(index),
            _ => {}
        }
    }
    if let Request::Watch(watch) = &mut request { watch.subtitle = subtitle; }
    Ok((request, theme, language))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(args: &[&str]) -> Result<(Request, String, Language), &'static str> {
        parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn rustyfiles_can_open_either_page_with_its_appearance_arguments() {
        assert_eq!(launch(&[]).unwrap().0, Request::Show(Page::Downloads));
        assert_eq!(launch(&["--lang", "ko-KR", "--settings"]).unwrap().2, Language::Korean);
        assert_eq!(launch(&["--add", "--lang", "ko-KR"]).unwrap().2, Language::English);
        assert_eq!(launch(&["--theme", "dark", "--lang", "en", "--settings"]).unwrap(),
            (Request::Show(Page::Settings), "dark".into(), Language::English));
        assert_eq!(launch(&["--settings", "--theme", "black"]).unwrap(),
            (Request::Show(Page::Settings), "black".into(), Language::English));
    }

    #[test]
    fn a_choice_click_only_accepts_a_download_id() {
        let gid = "6164000000000001";
        assert_eq!(launch(&["--choose", gid]).unwrap().0, Request::Choose(gid.into()));
        assert!(launch(&["--choose", "--settings"]).is_err());
        assert!(launch(&["--choose"]).is_err());
    }

    #[test]
    fn watch_keeps_the_live_gid_and_one_based_file_indices() {
        let gid = "400000000000000a";
        assert_eq!(launch(&["--theme", "light", "--watch", gid, "1", "--subtitle", "3"]).unwrap(),
            (Request::Watch(Watch { gid: gid.into(), file: 1, subtitle: Some(3) }), "light".into(), Language::English));
        for file in ["0", "-1", "movie"] {
            assert!(launch(&["--watch", gid, file]).is_err());
        }
        assert!(launch(&["--watch", gid]).is_err());
    }

    #[test]
    fn add_items_cannot_redirect_the_launch() {
        assert_eq!(launch(&["--add", "film.torrent", "--watch", "--settings"]).unwrap().0,
            Request::Add(vec!["film.torrent".into(), "--watch".into(), "--settings".into()]));
    }
}
