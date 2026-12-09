//! Fork: what the Its-Ora fork adds to the window, apart from the lines it
//! changes in place (each marked "Fork:" where it is).
//!
//! - [`hidden`]: servers and folders hidden from the rail, and Show All.
//! - [`dm_groups`]: the DM list's named, coloured groups.
//! - [`spotify`]: the Spotify player over the account panel.
//! - [`translate`]: the translator by AI.
//! - [`archive`]: the logger's settings.
//! - [`activity`]: who types or wrote last, at a channel's row.

pub mod activity;
pub mod archive;
pub mod dm_groups;
pub mod hidden;
pub mod spotify;
pub mod translate;

use iced::Task;

/// Fork: a ping's blue, on the badges and the mentioned message's tint.
pub const PING_BLUE: u32 = 0xFF_3E_8B_FF;
/// [`PING_BLUE`] as a colour.
pub const PING: iced::Color = iced::Color::from_rgb8(0x3e, 0x8b, 0xff);

/// The blue badge's look, for a theme's badge painter.
pub fn ping_badge() -> yapfast_core::themes::lists::MentionBadge {
    yapfast_core::themes::lists::MentionBadge {
        ground: Some(PING_BLUE),
        ink: Some(0xFF_FF_FF_FF),
        ..Default::default()
    }
}

use crate::app::{App, Message};

/// What the fork's parts hold while the window is open.
#[derive(Default)]
pub struct State {
    /// The DM group being renamed in its heading, by id, and the name typed.
    pub renaming: Option<(String, String)>,
    /// What Spotify last played, kept while it's paused.
    pub spotify: spotify::Held,
    /// The translator's keys, translations and batches.
    pub translate: translate::State,
}

/// What's done in the fork's parts.
#[derive(Clone, Debug)]
pub enum Event {
    /// The name typed in a DM group's heading, kept, or let go.
    GroupName(String),
    GroupSave,
    GroupCancel,
    /// A server the DM search found opens.
    OpenServer(String),
    /// A button of the Spotify player.
    Spotify(yapfast_core::chat::SpotifyControl),
    /// The translator's button, settings and answers.
    Translate(translate::Event),
    /// The logger's settings.
    Archive(archive::Event),
}

pub fn update(app: &mut App, event: Event) -> Task<Message> {
    match event {
        Event::GroupName(name) => {
            if let Some((_, typed)) = &mut app.fork.renaming {
                *typed = name;
            }
            Task::none()
        }
        Event::GroupSave => dm_groups::save_name(app),
        Event::GroupCancel => {
            app.fork.renaming = None;
            app.lists_shown = None;
            app.sync()
        }
        Event::OpenServer(id) => {
            app.sidebar.filter.clear();
            app.lists_shown = None;
            app.client
                .dispatch(yapfast_core::application::Action::Navigate(
                    yapfast_core::application::Navigation::Server(id),
                ));
            app.sync()
        }
        Event::Spotify(control) => spotify::control(app, control),
        Event::Translate(event) => translate::update(app, event),
        Event::Archive(event) => archive::update(app, event),
    }
}

/// What one of the fork's menu rows does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// The menu's server or folder leaves the rail, or comes back.
    Hide,
    Unhide,
    /// The menu's DM goes into the group in the row's key, out of its
    /// group, or into a new one.
    MoveToGroup,
    Ungroup,
    NewGroup,
    /// The group heading's menu, the group by the menu's place: renamed in
    /// its heading, given the colour in the row's key, deleted.
    EditGroup,
    Recolor,
    DeleteGroup,
}

/// Carries out a fork row of the menu about `place`.
pub fn act(app: &mut App, place: &str, key: &str, act: Act) -> Task<Message> {
    match act {
        Act::Hide | Act::Unhide => hidden::act(app, place, act == Act::Hide),
        Act::MoveToGroup
        | Act::Ungroup
        | Act::NewGroup
        | Act::EditGroup
        | Act::Recolor
        | Act::DeleteGroup => dm_groups::act(app, place, key, act),
    }
}
