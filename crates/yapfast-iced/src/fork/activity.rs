//! Fork: what's going on in each channel, at its row's end: the avatars of
//! who is typing there, else who wrote last and when; for an empty voice
//! channel, who left it last and when. The last message and leaver come
//! from the archive (`yapfast_discord::archive::recent`).

use iced::{
    Alignment, Element,
    widget::{Row, text},
};
use yapfast_core::yapfast_discord::archive;

use crate::app::{App, Message};

/// Typers shown at most.
const TYPERS: usize = 3;
const AVATAR: f32 = 16.0;

/// Asks for the typers' avatars, after each batch of the core's events.
pub fn sync(app: &mut App) {
    let wanted: Vec<String> = app
        .client
        .state()
        .typing_avatars
        .values()
        .flatten()
        .filter(|avatar| !avatar.is_empty())
        .cloned()
        .collect();
    if !wanted.is_empty() {
        app.client.want_pictures(wanted);
    }
}

/// How long ago `at` (Unix milliseconds) was, briefly, in French.
fn ago(at: u64) -> String {
    let now = yapfast_core::clock::now_ms();
    let seconds = now.saturating_sub(at) / 1000;
    match seconds {
        0..60 => "à l'instant".to_owned(),
        60..3600 => format!("il y a {} min", seconds / 60),
        3600..86_400 => format!("il y a {} h", seconds / 3600),
        _ => format!("il y a {} j", seconds / 86_400),
    }
}

/// What a channel's row shows at its end, if anything.
pub fn channel_hint<'a>(
    cx: crate::ctx::Ctx<'a>,
    room: &str,
    voice: bool,
    busy: bool,
) -> Option<Element<'a, Message>> {
    let theme = cx.look.theme;
    if let Some(avatars) = cx
        .state
        .typing_avatars
        .get(room)
        .filter(|avatars| !avatars.is_empty())
    {
        let names = cx.state.typing.get(room);
        let mut typers = Row::new().spacing(2).align_y(Alignment::Center);
        for (at, avatar) in avatars.iter().take(TYPERS).enumerate() {
            let name = names
                .and_then(|names| names.get(at))
                .map_or("?", String::as_str);
            typers = typers.push(cx.avatar(
                Some(avatar.as_str()).filter(|avatar| !avatar.is_empty()),
                name,
                AVATAR,
                AVATAR / 2.0,
                1.0,
            ));
        }
        let dots = text("…").size(12).color(theme.secondary);
        return Some(
            Row::new()
                .push(typers)
                .push(dots)
                .spacing(2)
                .align_y(Alignment::Center)
                .into(),
        );
    }
    if busy {
        return None;
    }
    let (_, channel) = yapfast_core::discord::parse_room(room)?;
    let last = archive::recent(|recent| {
        if voice {
            recent.left.get(channel).cloned()
        } else {
            recent.messages.get(channel).cloned()
        }
    })?;
    let words = if voice {
        format!("{} est parti {}", last.name, ago(last.at))
    } else {
        format!("{} · {}", last.name, ago(last.at))
    };
    Some(
        iced::widget::container(
            text(words)
                .size(theme.type_size("small", 11.0))
                .color(theme.muted)
                .wrapping(text::Wrapping::None),
        )
        .max_width(130.0)
        .clip(true)
        .into(),
    )
}
