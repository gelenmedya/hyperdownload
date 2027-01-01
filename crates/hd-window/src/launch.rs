use serde::{Deserialize, Serialize};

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
    Confirm(Option<u64>),
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<(Request, String), &'static str> {
    let mut args = args.into_iter();
    let mut theme = "system".to_owned();
    let mut request = Request::Show(Page::Downloads);
    let mut subtitle = None;
    let index = |s: String| s.parse::<usize>().ok().filter(|n| *n > 0);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--theme" => if let Some(value) = args.next() { theme = value; },
            "--lang" => { args.next(); }
            "--settings" => request = Request::Show(Page::Settings),
            "--choose" => {
                let gid = args.next().filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or("Missing download ID.")?;
                request = Request::Choose(gid);
            }
            // Everything after --add belongs to the sheet, even a line that looks like a flag.
            "--add" => return Ok((Request::Add(args.collect()), theme)),
            "--watch" => {
                let gid = args.next().filter(|s| !s.is_empty()).ok_or("Missing download ID.")?;
                let file = args.next().and_then(index).ok_or("Missing file number.")?;
                request = Request::Watch(Watch { gid, file, subtitle: None });
            }
            "--subtitle" => subtitle = args.next().and_then(index),
            "--confirm" => {
                let id = args.next().and_then(|s| s.parse::<u64>().ok());
                request = Request::Confirm(id);
            }
            _ => {}
        }
    }
    if let Request::Watch(watch) = &mut request { watch.subtitle = subtitle; }
    Ok((request, theme))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(args: &[&str]) -> Result<(Request, String), &'static str> {
        parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn rustyfiles_can_open_either_page_with_its_appearance_arguments() {
        assert_eq!(launch(&[]).unwrap().0, Request::Show(Page::Downloads));
        assert_eq!(launch(&["--theme", "dark", "--lang", "en", "--settings"]).unwrap(),
            (Request::Show(Page::Settings), "dark".into()));
        assert_eq!(launch(&["--settings", "--theme", "black"]).unwrap(),
            (Request::Show(Page::Settings), "black".into()));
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
            (Request::Watch(Watch { gid: gid.into(), file: 1, subtitle: Some(3) }), "light".into()));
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

    #[test]
    fn confirm_parses_with_or_without_a_prompt_id() {
        assert_eq!(launch(&["--confirm"]).unwrap().0, Request::Confirm(None));
        assert_eq!(launch(&["--confirm", "42"]).unwrap().0, Request::Confirm(Some(42)));
        assert_eq!(launch(&["--what"]).unwrap().0, Request::Show(Page::Downloads));
    }
}
