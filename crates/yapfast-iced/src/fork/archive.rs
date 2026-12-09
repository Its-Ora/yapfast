//! Fork: the archive's settings: where everything Discord sends is kept
//! (`yapfast_discord::archive`), and how much it may take.

use std::path::{Path, PathBuf};

use iced::{
    Alignment, Element, Length, Task,
    widget::{row, text},
};
use yapfast_core::yapfast_discord::archive;

use crate::{
    app::{App, Message},
    controls::{Kind, action},
};

const GB: u64 = 1024 * 1024 * 1024;

/// What's done on the Logger page.
#[derive(Clone, Debug)]
pub enum Event {
    Choose,
    Chosen(Option<PathBuf>),
    Cap(String),
    /// Back to the folder beside Yapfast's data.
    Default,
}

/// The folder the archive keeps to: the one Settings chose, or `archive`
/// beside `layout.json`.
fn folder(root: &Path, layout: &crate::layout::Layout) -> PathBuf {
    layout
        .archive_dir
        .clone()
        .unwrap_or_else(|| root.join("archive"))
}

fn cap(layout: &crate::layout::Layout) -> u64 {
    layout
        .archive_cap_gb
        .filter(|gb| *gb > 0)
        .map_or(archive::DEFAULT_CAP, |gb| gb * GB)
}

/// Starts keeping, as the window opens.
pub fn start(root: &Path, layout: &crate::layout::Layout) {
    if cfg!(test) {
        return;
    }
    archive::configure(&folder(root, layout), cap(layout));
}

pub fn update(app: &mut App, event: Event) -> Task<Message> {
    let root = app.client.root().to_owned();
    match event {
        Event::Choose => {
            return Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .set_title("Where the logger keeps everything")
                        .pick_folder()
                        .await
                        .map(|folder| folder.path().to_owned())
                },
                |folder| Message::Fork(super::Event::Archive(Event::Chosen(folder))),
            );
        }
        Event::Chosen(None) => return Task::none(),
        Event::Chosen(Some(folder)) => {
            app.layout.archive_dir = Some(folder);
            crate::layout::store(&root, "archive_dir", &app.layout.archive_dir);
        }
        Event::Default => {
            app.layout.archive_dir = None;
            crate::layout::store(&root, "archive_dir", &app.layout.archive_dir);
        }
        Event::Cap(typed) => {
            let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
            app.layout.archive_cap_gb = digits.parse().ok();
            crate::layout::store(&root, "archive_cap_gb", app.layout.archive_cap_gb);
        }
    }
    archive::configure(&folder(&root, &app.layout), cap(&app.layout));
    Task::none()
}

fn size(bytes: u64) -> String {
    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Settings' Logger page.
pub fn settings_page<'a>(cx: crate::ctx::Ctx<'a>) -> Element<'a, Message> {
    let look = cx.look;
    let theme = look.theme;
    let send = |event: Event| Message::Fork(super::Event::Archive(event));
    let layout = cx.layout;
    let status = archive::status();
    let place = match &status {
        Some((dir, _)) => dir.display().to_string(),
        None => "Not keeping: the folder couldn't be opened".to_owned(),
    };
    let used = status.map_or(0, |(_, used)| used);
    let mut parts: Vec<Element<'a, Message>> = vec![crate::form::note(
        theme,
        "Everything Discord sends is kept here, even while you're away: messages, their edits \
         and deletions (shown in red), files, pictures and videos, avatars, emoji and who was \
         in voice when. Past the cap, the oldest go first. The files aren't encrypted.",
    )];
    let folder = crate::form::section("Folder")
        .push(crate::form::padded(
            text(place).size(14).color(theme.text).width(Length::Fill),
        ))
        .push(crate::form::padded(
            row![
                action(
                    theme,
                    "Choose a folder",
                    Kind::Primary,
                    Some(send(Event::Choose))
                )
                .small(),
                action(
                    theme,
                    "Default folder",
                    Kind::Plain,
                    Some(send(Event::Default))
                )
                .small(),
            ]
            .spacing(8),
        ));
    parts.extend(folder.view(look));
    let typed = layout
        .archive_cap_gb
        .map(|gb| gb.to_string())
        .unwrap_or_default();
    let limit = crate::form::section("Space")
        .push(crate::form::padded(
            row![
                text("Most it may take (GB)")
                    .size(14)
                    .color(theme.text)
                    .width(Length::Fill),
                crate::controls::field(
                    theme,
                    iced::widget::Id::new("archive-cap"),
                    "30",
                    &typed,
                    false,
                    true,
                )
                .on_input(move |typed| send(Event::Cap(typed)))
                .width(120),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ))
        .push(crate::form::padded(
            text(format!("Used: {} of {}", size(used), size(cap(layout))))
                .size(13)
                .color(theme.muted),
        ));
    parts.extend(limit.view(look));
    crate::form::sections(parts)
}
