use gpui::*;
use rf_ui::{FluentBuilder as _, h_flex, tokens::motion};

use crate::model::{Bar, Row};

pub fn ember() -> Hsla {
    rgb(0xff6a1a).into()
}

pub fn progress(row: &Row, track: Hsla, animate: bool) -> Option<AnyElement> {
    sized(row, track, animate, px(6.))
}

pub fn sized(row: &Row, track: Hsla, animate: bool, height: Pixels) -> Option<AnyElement> {
    let base = div().relative().h(height).w_full().rounded_full().overflow_hidden().bg(track);
    let bar = match &row.bar {
        Bar::None => return None,
        Bar::Searching => {
            let stripe = div().absolute().top_0().h_full().w(relative(0.3)).rounded_full().bg(ember().opacity(0.7));
            let stripe = if animate {
                stripe.with_animation("peers", Animation::new(motion::TRANSFER_PULSE).repeat().with_easing(ease_in_out),
                    |el, t| el.left(relative(t * 1.3 - 0.3))).into_any_element()
            } else {
                stripe.left(relative(0.35)).into_any_element()
            };
            base.child(stripe)
        }
        Bar::Map(map) if !map.is_empty() => {
            let count = map.len().min(120);
            base.flex().children(map.bytes().take(count).map(|b| {
                let f = f32::from(b.saturating_sub(b'0').min(9)) / 9.;
                div().h_full().w(relative(1. / count as f32)).when(f > 0., |d| d.bg(ember().opacity(0.2 + 0.8 * f)))
            }))
        }
        Bar::Segments(segments) if !segments.is_empty() && row.total > 0 => {
            // Each connection owns its byte range, even when the ranges are uneven.
            let span: f32 = segments.iter().map(|s| s.1.saturating_sub(s.0) as f32).sum();
            h_flex().h(height).w_full().children(segments.iter().enumerate().map(|(i, &(start, end, written, active))| {
                let width = end.saturating_sub(start).max(1) as f32;
                let f = (written as f32 / width).min(1.);
                let fill = h_flex().h_full().w(relative(f)).justify_end().rounded_full().bg(ember())
                    .when(active && f > 0. && f < 1., |d| d.child(div().h_full().w(px(3.)).rounded_full().bg(rgb(0xffc59a))));
                div().h_full().w(relative(width / span.max(1.))).when(i + 1 < segments.len(), |d| d.pr(px(2.)))
                    .child(div().size_full().rounded_full().bg(track).child(fill))
            }))
        }
        _ => base.child(div().h_full().w(relative(row.fraction())).rounded_full().bg(ember())),
    };
    Some(bar.into_any_element())
}
