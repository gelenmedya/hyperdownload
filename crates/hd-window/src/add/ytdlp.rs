use gpui::*;
use rf_ui::input::{Input, InputState};
use rf_ui::tokens::{BORDER, icon, motion, radius, space, typography as ty};
use rf_ui::{FluentBuilder as _, Icon, IconName as I, h_flex, v_flex};
use serde_json::{Value, json};

use crate::look::Palette;
use crate::view::button;

#[derive(Clone, Debug)]
pub struct YtdlpInfo {
    pub title: String,
    pub uploader: String,
    pub duration: Option<u64>,
    pub is_playlist: bool,
    pub entry_count: Option<u64>,
    pub qualities: Vec<u32>,
    pub has_ffmpeg: bool,
}

impl YtdlpInfo {
    pub fn parse(v: &Value) -> Self {
        Self {
            title: v["title"].as_str().unwrap_or_default().to_owned(),
            uploader: v["uploader"].as_str().unwrap_or_default().to_owned(),
            duration: v["duration"].as_u64(),
            is_playlist: v["isPlaylist"] == true,
            entry_count: v["entryCount"].as_u64(),
            qualities: v["qualities"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|q| q.as_u64().map(|n| n as u32))
                .collect(),
            has_ffmpeg: v["hasFfmpeg"] == true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    VideoAudio,
    AudioOnly,
    VideoOnly,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VideoAudio => "video",
            Self::AudioOnly => "audio",
            Self::VideoOnly => "video_only",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::VideoAudio => "Video + Audio",
            Self::AudioOnly => "Audio only",
            Self::VideoOnly => "Video only",
        }
    }
}

pub struct YtdlpState {
    pub info: Option<YtdlpInfo>,
    pub probing: bool,
    pub probe_error: Option<String>,
    pub mode: Mode,
    pub quality: String,
    pub format: String,
    pub advanced_open: bool,
    pub subtitles: bool,
    pub embed_subs: bool,
    pub sub_langs: Entity<InputState>,
    pub embed_thumbnail: bool,
    pub embed_metadata: bool,
    pub sponsorblock: bool,
    pub cookies: String,
    pub playlist: bool,
    pub output_template: Entity<InputState>,
    pub extra_args: Entity<InputState>,
}

impl YtdlpState {
    pub fn new(
        default_sub_lang: String,
        default_cookies: String,
        is_playlist_url: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let sub_langs = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("en,tr");
            input.set_context_menu_enabled(false);
            input.set_value(default_sub_lang, window, cx);
            input
        });
        let output_template = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("%(title)s.%(ext)s");
            input.set_context_menu_enabled(false);
            input
        });
        let extra_args = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("e.g. --split-chapters");
            input.set_context_menu_enabled(false);
            input
        });
        Self {
            info: None,
            probing: false,
            probe_error: None,
            mode: Mode::VideoAudio,
            quality: "best".into(),
            format: "mp4".into(),
            advanced_open: false,
            subtitles: false,
            embed_subs: false,
            sub_langs,
            embed_thumbnail: false,
            embed_metadata: false,
            sponsorblock: false,
            cookies: default_cookies,
            playlist: is_playlist_url,
            output_template,
            extra_args,
        }
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if self.mode == mode {
            return;
        }
        let was_audio = self.mode == Mode::AudioOnly;
        self.mode = mode;
        if mode == Mode::AudioOnly && !was_audio {
            self.quality = "best".into();
            self.format = "mp3".into();
        } else if mode != Mode::AudioOnly && was_audio {
            self.quality = "best".into();
            self.format = "mp4".into();
        }
    }

    pub fn advanced_active_count(&self, cx: &App) -> usize {
        let mut n = 0;
        if self.subtitles { n += 1; }
        if self.embed_thumbnail { n += 1; }
        if self.embed_metadata { n += 1; }
        if self.sponsorblock { n += 1; }
        if !self.cookies.is_empty() { n += 1; }
        if self.playlist { n += 1; }
        if !self.output_template.read(cx).value().trim().is_empty() { n += 1; }
        if !self.extra_args.read(cx).value().trim().is_empty() { n += 1; }
        n
    }

    pub fn to_rpc_options(&self, cx: &App) -> Value {
        json!({
            "mode": self.mode.as_str(),
            "quality": self.quality,
            "format": self.format,
            "title": self.info.as_ref().map(|i| i.title.clone()).unwrap_or_default(),
            "subtitles": self.subtitles,
            "embed_subs": self.embed_subs,
            "sub_langs": self.sub_langs.read(cx).value().trim().to_owned(),
            "embed_thumbnail": self.embed_thumbnail,
            "embed_metadata": self.embed_metadata,
            "sponsorblock": self.sponsorblock,
            "cookies_from_browser": self.cookies,
            "playlist": self.playlist,
            "output_template": self.output_template.read(cx).value().trim().to_owned(),
            "extra_args": self.extra_args.read(cx).value().trim().to_owned(),
        })
    }
}

pub fn format_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn pill(id: impl Into<ElementId>, label: impl Into<SharedString>, p: Palette, selected: bool) -> Stateful<Div> {
    let label = label.into();
    button(id, label.clone(), p)
        .px(space::SM)
        .h(rems(1.875))
        .when(selected, |d| {
            d.bg(p.selection)
                .border_color(p.accent.opacity(0.6))
                .text_color(p.accent)
        })
        .child(label)
}

fn check_row(
    id: impl Into<ElementId>,
    label: &'static str,
    checked: bool,
    p: Palette,
) -> Stateful<Div> {
    button(id, label, p)
        .h(rems(1.875))
        .px(space::XS)
        .aria_selected(checked)
        .child(Icon::new(if checked { I::SquareCheck } else { I::Square }).size(icon::MD).text_color(if checked { p.accent } else { p.secondary }))
        .child(label)
}

fn field_label(text: &'static str, p: Palette) -> Div {
    ty::CAPTION.apply(div()).text_color(p.secondary).child(text)
}

pub fn render_ytdlp(
    entry_id: usize,
    yt: &YtdlpState,
    ytdlp_available: bool,
    ffmpeg_available: bool,
    animate: bool,
    p: Palette,
    window: &Window,
    cx: &Context<super::Sheet>,
) -> Div {
    let mut box_div = v_flex()
        .gap(space::SM)
        .p(space::SM)
        .rounded(radius::MEDIUM)
        .bg(p.content)
        .border(BORDER)
        .border_color(p.border);

    if !ytdlp_available {
        box_div = box_div.child(
            h_flex()
                .gap(space::XS)
                .p(space::XS)
                .rounded(radius::SMALL)
                .bg(p.danger.opacity(0.12))
                .text_color(p.danger)
                .child(Icon::new(I::CircleAlert).size(icon::SM))
                .child(ty::CAPTION.apply(div()).flex_1().child(
                    "yt-dlp was not found. Install yt-dlp or set its path in Settings → Video sites.",
                )),
        );
    }

    // Metadata header
    if let Some(info) = &yt.info {
        let mut meta = Vec::new();
        if !info.uploader.is_empty() {
            meta.push(info.uploader.clone());
        }
        if let Some(d) = info.duration {
            meta.push(format_duration(d));
        }
        if info.is_playlist {
            let count = info
                .entry_count
                .map(|n| format!("Playlist · {n} videos"))
                .unwrap_or_else(|| "Playlist".into());
            meta.push(count);
        }
        box_div = box_div.child(
            v_flex()
                .gap(space::XXS)
                .pb(space::XS)
                .border_b(BORDER)
                .border_color(p.divider)
                .child(ty::LABEL.apply(div()).truncate().child(if info.title.is_empty() {
                    "YouTube video".to_owned()
                } else {
                    info.title.clone()
                }))
                .when(!meta.is_empty(), |d| {
                    d.child(ty::CAPTION.apply(div()).text_color(p.secondary).child(meta.join("  ·  ")))
                }),
        );
    } else if yt.probing {
        let stripe = div()
            .absolute()
            .top_0()
            .h_full()
            .w(relative(0.3))
            .rounded_full()
            .bg(p.accent);
        let stripe = if animate {
            stripe
                .with_animation(
                    ("yt-probe", entry_id),
                    Animation::new(motion::TRANSFER_PULSE).repeat().with_easing(ease_in_out),
                    |el, t| el.left(relative(t * 1.3 - 0.3)),
                )
                .into_any_element()
        } else {
            stripe.left(relative(0.35)).into_any_element()
        };
        box_div = box_div.child(
            v_flex()
                .gap(space::XS)
                .child(ty::CAPTION.apply(div()).text_color(p.secondary).child("Fetching video info…"))
                .child(div().relative().h(px(3.)).rounded_full().overflow_hidden().bg(p.divider).child(stripe)),
        );
    } else if let Some(err) = &yt.probe_error {
        box_div = box_div.child(
            ty::CAPTION
                .apply(div())
                .text_color(p.secondary)
                .child(format!("Could not preview metadata: {err}")),
        );
    }

    // Mode row
    let mut mode_row = h_flex().flex_wrap().gap(space::XS);
    for mode in [Mode::VideoAudio, Mode::AudioOnly, Mode::VideoOnly] {
        let selected = yt.mode == mode;
        mode_row = mode_row.child(
            pill(("yt-mode", entry_id * 16 + mode as usize), mode.label(), p, selected).on_click(
                cx.listener(move |s, _, _, cx| {
                    if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                        && let Some(yt) = &mut e.ytdlp
                    {
                        yt.set_mode(mode);
                        cx.notify();
                    }
                }),
            ),
        );
    }
    box_div = box_div.child(v_flex().gap(space::XXS).child(field_label("Mode", p)).child(mode_row));

    // Quality row
    let mut quality_row = h_flex().flex_wrap().gap(space::XS);
    let qualities: Vec<(String, String)> = if yt.mode == Mode::AudioOnly {
        vec![
            ("best".into(), "Best".into()),
            ("320k".into(), "320 kbps".into()),
            ("192k".into(), "192 kbps".into()),
            ("128k".into(), "128 kbps".into()),
        ]
    } else {
        let presets = [2160u32, 1440, 1080, 720, 480, 360];
        let mut out = vec![("best".into(), "Best".into())];
        let probed = yt.info.as_ref().map(|i| i.qualities.as_slice()).unwrap_or(&[]);
        if probed.is_empty() {
            for h in presets {
                out.push((h.to_string(), format!("{h}p")));
            }
        } else {
            for h in presets {
                if probed.iter().any(|&p_h| p_h >= h) {
                    out.push((h.to_string(), format!("{h}p")));
                }
            }
        }
        out
    };
    for (qi, (val, label)) in qualities.into_iter().enumerate() {
        let selected = yt.quality == val;
        quality_row = quality_row.child(
            pill(("yt-q", entry_id * 32 + qi), label, p, selected).on_click(cx.listener(
                move |s, _, _, cx| {
                    if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                        && let Some(yt) = &mut e.ytdlp
                    {
                        yt.quality = val.clone();
                        cx.notify();
                    }
                },
            )),
        );
    }
    box_div = box_div.child(v_flex().gap(space::XXS).child(field_label("Quality", p)).child(quality_row));

    // Format row
    let formats: &[(&str, &str)] = match yt.mode {
        Mode::AudioOnly => &[
            ("mp3", "MP3"),
            ("m4a", "M4A"),
            ("opus", "Opus"),
            ("flac", "FLAC"),
            ("wav", "WAV"),
        ],
        Mode::VideoOnly => &[("mp4", "MP4"), ("webm", "WebM"), ("auto", "Auto")],
        Mode::VideoAudio => &[("mp4", "MP4"), ("mkv", "MKV"), ("webm", "WebM"), ("auto", "Auto")],
    };
    let mut format_row = h_flex().flex_wrap().gap(space::XS);
    for (fi, &(val, label)) in formats.iter().enumerate() {
        let selected = yt.format == val;
        format_row = format_row.child(
            pill(("yt-fmt", entry_id * 16 + fi), label, p, selected).on_click(cx.listener(
                move |s, _, _, cx| {
                    if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                        && let Some(yt) = &mut e.ytdlp
                    {
                        yt.format = val.to_owned();
                        cx.notify();
                    }
                },
            )),
        );
    }
    box_div = box_div.child(v_flex().gap(space::XXS).child(field_label("Format", p)).child(format_row));

    let has_ffmpeg = yt.info.as_ref().map_or(ffmpeg_available, |i| i.has_ffmpeg);
    if !has_ffmpeg && (yt.mode == Mode::AudioOnly || matches!(yt.format.as_str(), "mp4" | "mkv" | "webm")) {
        box_div = box_div.child(ty::CAPTION.apply(div()).text_color(p.secondary).child(
            "ffmpeg not found: single-file streams will be used instead of merging or converting.",
        ));
    }

    // Expandable Advanced section
    let active_adv = yt.advanced_active_count(cx);
    let adv_label = if active_adv > 0 {
        format!("Advanced · {active_adv} active")
    } else {
        "Advanced".to_owned()
    };
    box_div = box_div.child(
        div()
            .pt(space::XS)
            .border_t(BORDER)
            .border_color(p.divider)
            .child(
                button(("yt-adv-toggle", entry_id), adv_label.clone(), p)
                    .h(rems(1.875))
                    .px(space::XS)
                    .justify_start()
                    .child(Icon::new(if yt.advanced_open { I::ChevronDown } else { I::ChevronRight }).size(icon::SM))
                    .child(ty::CAPTION.apply(div()).child(adv_label))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                            && let Some(yt) = &mut e.ytdlp
                        {
                            yt.advanced_open ^= true;
                            cx.notify();
                        }
                    })),
            ),
    );

    if yt.advanced_open {
        let mut adv = v_flex().gap(space::SM).pt(space::XXS);

        // Checkboxes
        let toggles = h_flex()
            .flex_wrap()
            .gap(space::XS)
            .child(
                check_row(("yt-sub", entry_id), "Subtitles", yt.subtitles, p).on_click(cx.listener(
                    move |s, _, _, cx| {
                        if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                            && let Some(yt) = &mut e.ytdlp
                        {
                            yt.subtitles ^= true;
                            cx.notify();
                        }
                    },
                )),
            )
            .when(yt.subtitles, |d| {
                d.child(
                    check_row(("yt-esub", entry_id), "Embed subtitles", yt.embed_subs, p).on_click(
                        cx.listener(move |s, _, _, cx| {
                            if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                                && let Some(yt) = &mut e.ytdlp
                            {
                                yt.embed_subs ^= true;
                                cx.notify();
                            }
                        }),
                    ),
                )
            })
            .child(
                check_row(("yt-thumb", entry_id), "Embed thumbnail", yt.embed_thumbnail, p).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                            && let Some(yt) = &mut e.ytdlp
                        {
                            yt.embed_thumbnail ^= true;
                            cx.notify();
                        }
                    }),
                ),
            )
            .child(
                check_row(("yt-meta", entry_id), "Embed metadata", yt.embed_metadata, p).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                            && let Some(yt) = &mut e.ytdlp
                        {
                            yt.embed_metadata ^= true;
                            cx.notify();
                        }
                    }),
                ),
            )
            .child(
                check_row(("yt-sb", entry_id), "SponsorBlock", yt.sponsorblock, p).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                            && let Some(yt) = &mut e.ytdlp
                        {
                            yt.sponsorblock ^= true;
                            cx.notify();
                        }
                    }),
                ),
            );
        adv = adv.child(toggles);

        if yt.subtitles {
            let focused = yt.sub_langs.focus_handle(cx).is_focused(window);
            adv = adv.child(
                v_flex()
                    .gap(space::XXS)
                    .child(field_label("Subtitle languages (comma-separated)", p))
                    .child(
                        Input::new(&yt.sub_langs, |_, _, _, _| {})
                            .appearance(false)
                            .rounded(radius::SMALL)
                            .bg(p.card)
                            .h(rems(1.875))
                            .border(px(2.))
                            .border_color(if focused { p.accent } else { p.border }),
                    ),
            );
        }

        // Playlist row
        let playlist_row = h_flex()
            .flex_wrap()
            .gap(space::XS)
            .child(
                pill(("yt-pl-one", entry_id), "Single video", p, !yt.playlist).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                            && let Some(yt) = &mut e.ytdlp
                        {
                            yt.playlist = false;
                            cx.notify();
                        }
                    }),
                ),
            )
            .child(
                pill(("yt-pl-all", entry_id), "Full playlist", p, yt.playlist).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                            && let Some(yt) = &mut e.ytdlp
                        {
                            yt.playlist = true;
                            cx.notify();
                        }
                    }),
                ),
            );
        adv = adv.child(v_flex().gap(space::XXS).child(field_label("Playlist", p)).child(playlist_row));

        // Cookies from browser
        let mut cookies_row = h_flex().flex_wrap().gap(space::XS);
        for (ci, &(val, label)) in [
            ("", "None"),
            ("chrome", "Chrome"),
            ("edge", "Edge"),
            ("firefox", "Firefox"),
            ("brave", "Brave"),
        ]
        .iter()
        .enumerate()
        {
            let selected = yt.cookies == val;
            cookies_row = cookies_row.child(
                pill(("yt-ck", entry_id * 16 + ci), label, p, selected).on_click(cx.listener(
                    move |s, _, _, cx| {
                        if let Some(e) = s.entries.iter_mut().find(|e| e.id == entry_id)
                            && let Some(yt) = &mut e.ytdlp
                        {
                            yt.cookies = val.to_owned();
                            cx.notify();
                        }
                    },
                )),
            );
        }
        adv = adv.child(
            v_flex()
                .gap(space::XXS)
                .child(field_label("Cookies from browser", p))
                .child(cookies_row),
        );

        // Filename template
        let tpl_focused = yt.output_template.focus_handle(cx).is_focused(window);
        adv = adv.child(
            v_flex()
                .gap(space::XXS)
                .child(field_label("Filename template", p))
                .child(
                    Input::new(&yt.output_template, |_, _, _, _| {})
                        .appearance(false)
                        .rounded(radius::SMALL)
                        .bg(p.card)
                        .h(rems(1.875))
                        .border(px(2.))
                        .border_color(if tpl_focused { p.accent } else { p.border }),
                ),
        );

        // Extra args
        let extra_focused = yt.extra_args.focus_handle(cx).is_focused(window);
        adv = adv.child(
            v_flex()
                .gap(space::XXS)
                .child(field_label("Extra yt-dlp arguments", p))
                .child(
                    Input::new(&yt.extra_args, |_, _, _, _| {})
                        .appearance(false)
                        .rounded(radius::SMALL)
                        .bg(p.card)
                        .h(rems(1.875))
                        .border(px(2.))
                        .border_color(if extra_focused { p.accent } else { p.border }),
                ),
        );

        box_div = box_div.child(adv);
    }

    box_div
}
