use std::sync::Arc;

use iced::alignment::{Horizontal, Vertical};
use iced::widget::{
    button, column, container, image, mouse_area, row, rule, scrollable, shader, slider, space,
    stack, text, Container,
};
use iced::{Background, Border, Color, Element, Font, Length, Padding};

use super::shader::OrbVisualizer;
use super::Message;
use crate::keymap::{filter_commands, CommandId, COMMANDS};
use crate::lyric::active_line_index;
use crate::model::{PlayMode, PlaybackState, TrackSource};
use crate::ui::{format_mmss, App, BufferKind, MinibufferMode};
use crate::visualizer::GpuOrb;

pub const PURE_BLACK: Color = Color::from_rgb(0.0, 0.0, 0.0);
pub const CARD_PURPLE: Color = Color::from_rgb(133.0 / 255.0, 123.0 / 255.0, 193.0 / 255.0);
pub const PHOSPHOR_GREEN: Color = Color::from_rgb(79.0 / 255.0, 209.0 / 255.0, 139.0 / 255.0);
pub const CONSOLE_LIGHT: Color = Color::from_rgb(196.0 / 255.0, 200.0 / 255.0, 210.0 / 255.0);
pub const CONSOLE_SOFT: Color = Color::from_rgb(150.0 / 255.0, 154.0 / 255.0, 164.0 / 255.0);
pub const CONSOLE_DIM: Color = Color::from_rgb(108.0 / 255.0, 112.0 / 255.0, 122.0 / 255.0);
pub const SUB_DIVIDER: Color = Color::from_rgb(62.0 / 255.0, 58.0 / 255.0, 92.0 / 255.0);
pub const SELECT_BG: Color = Color::from_rgb(28.0 / 255.0, 25.0 / 255.0, 42.0 / 255.0);
pub const ERROR_ROSE: Color = Color::from_rgb(224.0 / 255.0, 96.0 / 255.0, 112.0 / 255.0);

fn play_mode_color(mode: PlayMode) -> Color {
    match mode {
        PlayMode::ListLoop => PHOSPHOR_GREEN,
        PlayMode::SingleLoop => Color::from_rgb(245.0 / 255.0, 183.0 / 255.0, 79.0 / 255.0),
        PlayMode::Shuffle => Color::from_rgb(166.0 / 255.0, 136.0 / 255.0, 250.0 / 255.0),
        PlayMode::Ordered => Color::from_rgb(79.0 / 255.0, 209.0 / 255.0, 232.0 / 255.0),
    }
}

fn progress_slider_style(active_color: Color) -> impl Fn(&iced::Theme, slider::Status) -> slider::Style {
    move |_theme, status| {
        let handle_r = match status {
            slider::Status::Hovered | slider::Status::Dragged => 5.0,
            slider::Status::Active => 4.0,
        };
        slider::Style {
            rail: slider::Rail {
                backgrounds: (
                    Background::Color(active_color),
                    Background::Color(SUB_DIVIDER),
                ),
                width: 3.0,
                border: Border {
                    radius: 2.0.into(),
                    ..Default::default()
                },
            },
            handle: slider::Handle {
                shape: slider::HandleShape::Circle { radius: handle_r },
                background: Background::Color(active_color),
                border_width: 0.0,
                border_color: Color::TRANSPARENT,
            },
        }
    }
}

fn ghost_button<'a>(
    label: impl Into<String>,
    fg: Color,
    msg: Message,
) -> Element<'a, Message> {
    button(text(label.into()).size(13).color(fg).font(Font::MONOSPACE))
        .padding([3, 8])
        .style(move |_theme, status| {
            let bg = match status {
                button::Status::Hovered | button::Status::Pressed => Some(Background::Color(SELECT_BG)),
                _ => None,
            };
            button::Style {
                background: bg,
                text_color: fg,
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 3.0.into(),
                },
                ..Default::default()
            }
        })
        .on_press(msg)
        .into()
}

/// 顶层视图：按当前 Buffer 渲染主页、GPU 播放页或列表页，并叠放底部 Emacs Minibuffer 与 M-x 浮层。
pub fn build_view<'a>(
    app: &'a App,
    lain_avatar: &'a image::Handle,
    cover_handle: Option<&'a image::Handle>,
    orbs: &'a Arc<Vec<GpuOrb>>,
) -> Element<'a, Message> {
    let body: Element<'a, Message> = match app.active_buffer {
        BufferKind::Home => view_home(app, lain_avatar),
        BufferKind::Album => view_album(app, cover_handle, orbs),
        BufferKind::Help => view_help(app),
        _ => view_list(app),
    };

    let main_col = column![
        container(body).width(Length::Fill).height(Length::Fill),
        view_minibuffer_bar(app),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    let root = container(main_col)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(PURE_BLACK)),
            ..Default::default()
        });

    if let MinibufferMode::CommandPalette { input, selected } = &app.minibuffer {
        stack![root, view_command_palette(input, *selected)]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        root.into()
    }
}

fn view_home<'a>(app: &'a App, lain_avatar: &'a image::Handle) -> Element<'a, Message> {
    let username = app
        .user
        .as_ref()
        .map(|u| u.nickname.as_str())
        .unwrap_or("guest");
    let today_hms = app.stats.format_today_hms();
    let (state_label, state_color) = match app.playback_state {
        PlaybackState::Playing => ("PLAYING", PHOSPHOR_GREEN),
        PlaybackState::Paused => ("PAUSED", CARD_PURPLE),
        PlaybackState::Loading => ("LOADING", CARD_PURPLE),
        PlaybackState::Stopped => ("IDLE", CONSOLE_DIM),
    };
    let track_text = match &app.now_playing {
        Some(t) => t.display_title(),
        None => format!("Music Listener {username}.node.1 is active."),
    };

    let progress_row: Element<'a, Message> = if app.now_playing.is_some() {
        row![
            slider(0.0..=1.0, app.progress_ratio(), Message::SeekRatio)
                .step(0.002)
                .style(progress_slider_style(state_color))
                .width(Length::Fill),
            text(format!(
                "{} / {}",
                format_mmss(app.position_secs),
                format_mmss(app.duration_secs)
            ))
            .size(12)
            .color(CONSOLE_SOFT)
            .font(Font::MONOSPACE),
        ]
        .spacing(10)
        .align_y(Vertical::Center)
        .into()
    } else {
        text(";; STREAM-READY  ·  (boot :audio \"LISC-ENGINE\")")
            .size(12)
            .color(CARD_PURPLE)
            .font(Font::MONOSPACE)
            .into()
    };

    let nav_row = row![
        ghost_button("[r] recent", CONSOLE_SOFT, Message::Command(CommandId::ShowRecent)),
        ghost_button("[p] playlist", CONSOLE_SOFT, Message::Command(CommandId::ShowPlaylists)),
        ghost_button("[v] playing", CARD_PURPLE, Message::Command(CommandId::ShowAlbum)),
        ghost_button("[C-x s] search", CONSOLE_SOFT, Message::Command(CommandId::SearchNetease)),
        ghost_button("[h] help", CONSOLE_DIM, Message::Command(CommandId::ShowHelp)),
    ]
    .spacing(6);

    let console_pane = column![
        row![
            text(format!("Lisc // {username}"))
                .size(15)
                .color(CARD_PURPLE)
                .font(Font::MONOSPACE),
            space::horizontal(),
            text("Today: ")
                .size(12)
                .color(Color::from_rgb(52.0 / 255.0, 148.0 / 255.0, 98.0 / 255.0))
                .font(Font::MONOSPACE),
            text(today_hms).size(13).color(PHOSPHOR_GREEN).font(Font::MONOSPACE),
        ]
        .align_y(Vertical::Center),
        row![
            text("BREATHING . LISTENING . LOOP")
                .size(12)
                .color(CONSOLE_SOFT)
                .font(Font::MONOSPACE),
            space::horizontal(),
            text(format!("[{}] ", app.play_mode.badge()))
                .size(12)
                .color(play_mode_color(app.play_mode))
                .font(Font::MONOSPACE),
            text(format!("VOL {}% · {}", app.volume, app.display_audio_spec()))
                .size(12)
                .color(CONSOLE_DIM)
                .font(Font::MONOSPACE),
        ]
        .align_y(Vertical::Center),
        row![
            text(format!("[{state_label}] "))
                .size(13)
                .color(state_color)
                .font(Font::MONOSPACE),
            text(track_text).size(13).color(CONSOLE_LIGHT).font(Font::MONOSPACE),
        ],
        progress_row,
        nav_row,
    ]
    .spacing(8)
    .padding(Padding::from([12, 18]));

    let avatar_pane = container(
        image(lain_avatar.clone())
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::FillPortion(6))
    .align_x(Horizontal::Center)
    .align_y(Vertical::Center)
    .padding(14);

    let card = container(column![
        avatar_pane,
        rule::horizontal(1).style(|_| rule::Style {
            color: CARD_PURPLE,
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
            snap: true,
        }),
        console_pane,
    ])
    .width(Length::Fixed(640.0))
    .max_height(560.0)
    .style(|_| container::Style {
        background: Some(Background::Color(PURE_BLACK)),
        border: Border {
            color: CARD_PURPLE,
            width: 1.0,
            radius: 2.0.into(),
        },
        ..Default::default()
    });

    let prompt_text = if app.playback_state == PlaybackState::Playing {
        "STREAM ACTIVE · PRESS SPACE TO PAUSE"
    } else {
        "PRESS SPACE TO START LISTENING"
    };

    let footer = column![
        row![
            text("· tip: ").size(12).color(CONSOLE_DIM).font(Font::MONOSPACE),
            text("\"There is no such thing as silence.\"")
                .size(12)
                .color(CONSOLE_SOFT)
                .font(Font::MONOSPACE),
        ],
        mouse_area(
            text(prompt_text)
                .size(12)
                .color(CONSOLE_SOFT)
                .font(Font::MONOSPACE)
        )
        .on_press(Message::Command(CommandId::TogglePlay)),
    ]
    .spacing(4)
    .align_x(Horizontal::Center);

    container(
        column![card, footer]
            .spacing(16)
            .align_x(Horizontal::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Horizontal::Center)
    .align_y(Vertical::Center)
    .padding(20)
    .into()
}

fn view_album<'a>(
    app: &'a App,
    cover_handle: Option<&'a image::Handle>,
    orbs: &'a Arc<Vec<GpuOrb>>,
) -> Element<'a, Message> {
    let viz_bg = shader(OrbVisualizer {
        orbs: Arc::clone(orbs),
        bin_count: app.musializer.bin_count(),
    })
    .width(Length::Fill)
    .height(Length::Fill);

    let user_prefix = app
        .user
        .as_ref()
        .map(|u| format!("{}  ·  ", u.nickname))
        .unwrap_or_default();

    let top_bar = row![
        text(user_prefix).size(13).color(CONSOLE_DIM).font(Font::MONOSPACE),
        text("playing").size(13).color(CARD_PURPLE).font(Font::MONOSPACE),
        space::horizontal(),
        ghost_button(
            format!("[{}]", app.play_mode.badge()),
            play_mode_color(app.play_mode),
            Message::Command(CommandId::CyclePlayMode),
        ),
        text(format!(
            "  ·  VOL {}%  ·  {}  · ",
            app.volume,
            app.display_audio_spec()
        ))
        .size(12)
        .color(CONSOLE_DIM)
        .font(Font::MONOSPACE),
        ghost_button("q back", CONSOLE_DIM, Message::Command(CommandId::PreviousBuffer)),
    ]
    .align_y(Vertical::Center)
    .padding(Padding::from([10, 20]));

    let lyrics_pane = view_lyrics_pane(app);
    let cover_pane = view_cover_pane(app, cover_handle);

    let upper_half = row![
        container(lyrics_pane)
            .width(Length::FillPortion(1))
            .height(Length::Fill)
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center)
            .padding(Padding::from([8, 24])),
        container(cover_pane)
            .width(Length::FillPortion(1))
            .height(Length::Fill)
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center)
            .padding(Padding::from([8, 24])),
    ]
    .width(Length::Fill)
    .height(Length::FillPortion(55));

    let overlay = column![
        top_bar,
        upper_half,
        space::vertical().height(Length::FillPortion(45)),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    stack![viz_bg, overlay]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn view_lyrics_pane<'a>(app: &'a App) -> Element<'a, Message> {
    if app.lyrics.is_empty() {
        let msg = if app.now_playing.is_none() {
            "♪ 暂无播放曲目 ♪"
        } else {
            "♪ 纯音乐 / 暂无歌词 ♪"
        };
        return text(msg).size(15).color(CONSOLE_DIM).into();
    }

    let active_idx = active_line_index(&app.lyrics, app.position_secs).unwrap_or(0);
    let has_trans = app.lyrics[active_idx].trans.is_some();
    let max_rows = if has_trans { 6 } else { 5 };
    let start_idx = active_idx.saturating_sub(2);

    let mut lines = column![].spacing(10).align_x(Horizontal::Center);
    let mut shown = 0usize;
    let mut i = start_idx;
    while i < app.lyrics.len() && shown < max_rows {
        let l = &app.lyrics[i];
        let dist = i.abs_diff(active_idx);
        let (col, sz) = match dist {
            0 => (Color::from_rgb(245.0 / 255.0, 248.0 / 255.0, 1.0), 19),
            1 => (Color::from_rgb(172.0 / 255.0, 178.0 / 255.0, 192.0 / 255.0), 15),
            2 => (Color::from_rgb(122.0 / 255.0, 128.0 / 255.0, 142.0 / 255.0), 14),
            _ => (Color::from_rgb(84.0 / 255.0, 90.0 / 255.0, 102.0 / 255.0), 13),
        };
        lines = lines.push(text(l.text.as_str()).size(sz).color(col));
        shown += 1;

        if dist == 0 && shown < max_rows {
            if let Some(tr) = &l.trans {
                lines = lines.push(
                    text(tr.as_str())
                        .size(14)
                        .color(Color::from_rgb(142.0 / 255.0, 198.0 / 255.0, 214.0 / 255.0)),
                );
                shown += 1;
            }
        }
        i += 1;
    }
    lines.into()
}

fn view_cover_pane<'a>(app: &'a App, cover_handle: Option<&'a image::Handle>) -> Element<'a, Message> {
    let cover_widget: Element<'a, Message> = match cover_handle {
        Some(h) => container(image(h.clone()).width(Length::Fixed(220.0)).height(Length::Fixed(220.0)))
            .style(|_| container::Style {
                border: Border {
                    color: SUB_DIVIDER,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..Default::default()
            })
            .into(),
        None => container(text("♪").size(44).color(CARD_PURPLE))
            .width(Length::Fixed(220.0))
            .height(Length::Fixed(220.0))
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.45))),
                border: Border {
                    color: SUB_DIVIDER,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..Default::default()
            })
            .into(),
    };

    let title_text = match &app.now_playing {
        Some(t) => format!("♪ {} ♪", t.display_title()),
        None => "♪ No track playing (r: recent · p: playlist) ♪".to_string(),
    };

    let play_label = if app.playback_state == PlaybackState::Playing {
        "❚❚ Pause"
    } else {
        "▶ Play"
    };

    let controls = row![
        ghost_button("⏮ Prev", CONSOLE_SOFT, Message::Command(CommandId::PreviousTrack)),
        ghost_button(play_label, PHOSPHOR_GREEN, Message::Command(CommandId::TogglePlay)),
        ghost_button("⏭ Next", CONSOLE_SOFT, Message::Command(CommandId::NextTrack)),
    ]
    .spacing(8);

    let mut col = column![cover_widget].spacing(10).align_x(Horizontal::Center);

    if app.now_playing.is_some() {
        let bar_color = if app.playback_state == PlaybackState::Playing {
            PHOSPHOR_GREEN
        } else {
            CARD_PURPLE
        };
        let bar = row![
            slider(0.0..=1.0, app.progress_ratio(), Message::SeekRatio)
                .step(0.002)
                .style(progress_slider_style(bar_color))
                .width(Length::Fixed(220.0)),
            text(format!(
                "{}/{}",
                format_mmss(app.position_secs),
                format_mmss(app.duration_secs)
            ))
            .size(12)
            .color(CONSOLE_SOFT)
            .font(Font::MONOSPACE),
        ]
        .spacing(10)
        .align_y(Vertical::Center);
        col = col.push(bar);
    }

    col = col
        .push(text(title_text).size(14).color(Color::from_rgb(0.90, 0.89, 0.87)))
        .push(controls);

    col.into()
}

fn view_subview_header<'a>(app: &'a App) -> Element<'a, Message> {
    let mut left = row![].align_y(Vertical::Center);
    if let Some(u) = &app.user {
        left = left
            .push(text(u.nickname.as_str()).size(14).color(CONSOLE_LIGHT))
            .push(text("  ·  ").size(13).color(CONSOLE_DIM).font(Font::MONOSPACE));
    }
    left = left.push(text(app.view_breadcrumb()).size(14).color(CARD_PURPLE).font(Font::MONOSPACE));
    if !app.buffer_filter.is_empty() {
        left = left.push(
            text(format!("  [/{}]", app.buffer_filter))
                .size(13)
                .color(PHOSPHOR_GREEN)
                .font(Font::MONOSPACE),
        );
    }

    let right = row![
        text(format!("{}  · ", app.display_audio_spec()))
            .size(12)
            .color(CONSOLE_DIM)
            .font(Font::MONOSPACE),
        ghost_button("v playing", CONSOLE_SOFT, Message::Command(CommandId::ShowAlbum)),
        ghost_button("q back", CONSOLE_SOFT, Message::Command(CommandId::PreviousBuffer)),
        ghost_button("M-x cmd", CARD_PURPLE, Message::Command(CommandId::ExecuteExtendedCommand)),
    ]
    .align_y(Vertical::Center);

    column![
        row![left, space::horizontal(), right]
            .align_y(Vertical::Center)
            .padding(Padding::from([12, 20])),
        container(rule::horizontal(1).style(|_| rule::Style {
            color: SUB_DIVIDER,
            radius: 0.0.into(),
            fill_mode: rule::FillMode::Full,
            snap: true,
        }))
        .padding(Padding::from([0, 20])),
    ]
    .into()
}

fn view_list<'a>(app: &'a App) -> Element<'a, Message> {
    let selected = app.list_state.selected();
    let mut rows = column![].spacing(2).padding(Padding::from([8, 20]));

    if app.active_buffer == BufferKind::Playlists {
        let mut vis = 0usize;
        if app.has_local_playlist_entry() {
            let is_sel = selected == Some(vis);
            rows = rows.push(list_row_button(
                is_sel,
                vis,
                row![
                    text("[LOCAL] ").size(13).color(PHOSPHOR_GREEN).font(Font::MONOSPACE),
                    text("Local Music").size(14).color(CONSOLE_LIGHT),
                    text(format!("  ({} 首)", app.local_tracks.len()))
                        .size(12)
                        .color(CONSOLE_DIM)
                        .font(Font::MONOSPACE),
                ]
                .into(),
            ));
            vis += 1;
        }
        for real_idx in app.filtered_playlist_indices() {
            let pl = &app.playlists[real_idx];
            let is_sel = selected == Some(vis);
            rows = rows.push(list_row_button(
                is_sel,
                vis,
                row![
                    text(format!("{:02}  ", vis + 1))
                        .size(12)
                        .color(CONSOLE_DIM)
                        .font(Font::MONOSPACE),
                    text(pl.name.as_str()).size(14).color(CONSOLE_LIGHT),
                    space::horizontal(),
                    text(format!("{} 首", pl.track_count))
                        .size(12)
                        .color(CONSOLE_DIM)
                        .font(Font::MONOSPACE),
                ]
                .align_y(Vertical::Center)
                .into(),
            ));
            vis += 1;
        }
    } else if let Some(tracks) = app.current_tracks_ref() {
        let cur_source = app.now_playing.as_ref().map(|t| &t.source);
        for (vis, real_idx) in app.filtered_track_indices(tracks).into_iter().enumerate() {
            let t = &tracks[real_idx];
            let is_sel = selected == Some(vis);
            let is_playing = cur_source == Some(&t.source);
            let marker = if is_playing { "▶ " } else { "  " };
            let tag = match t.source {
                TrackSource::Local(_) => "[L] ",
                TrackSource::Netease(_) => "",
            };
            let title_col = if is_playing { PHOSPHOR_GREEN } else { CONSOLE_LIGHT };
            let dur = if t.duration_ms > 0 {
                format_mmss(t.duration_ms as f64 / 1000.0)
            } else {
                "--:--".to_string()
            };

            rows = rows.push(list_row_button(
                is_sel,
                vis,
                row![
                    text(marker).size(13).color(PHOSPHOR_GREEN).font(Font::MONOSPACE),
                    text(format!("{:03}  ", vis + 1))
                        .size(12)
                        .color(CONSOLE_DIM)
                        .font(Font::MONOSPACE),
                    text(tag).size(12).color(CARD_PURPLE).font(Font::MONOSPACE),
                    text(t.name.as_str()).size(14).color(title_col),
                    text(if t.artist.is_empty() {
                        String::new()
                    } else {
                        format!("  ·  {}", t.artist)
                    })
                    .size(13)
                    .color(CONSOLE_SOFT),
                    space::horizontal(),
                    text(dur).size(12).color(CONSOLE_DIM).font(Font::MONOSPACE),
                ]
                .align_y(Vertical::Center)
                .into(),
            ));
        }
    }

    column![
        view_subview_header(app),
        scrollable(rows).width(Length::Fill).height(Length::Fill),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn list_row_button<'a>(
    selected: bool,
    vis_idx: usize,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    button(content)
        .width(Length::Fill)
        .padding([7, 12])
        .style(move |_theme, status| {
            let bg = if selected {
                Some(Background::Color(SELECT_BG))
            } else if matches!(status, button::Status::Hovered) {
                Some(Background::Color(Color::from_rgba(0.18, 0.16, 0.28, 0.55)))
            } else {
                None
            };
            button::Style {
                background: bg,
                text_color: CONSOLE_LIGHT,
                border: Border {
                    color: if selected { SUB_DIVIDER } else { Color::TRANSPARENT },
                    width: if selected { 1.0 } else { 0.0 },
                    radius: 3.0.into(),
                },
                ..Default::default()
            }
        })
        .on_press(Message::ActivateListRow(vis_idx))
        .into()
}

fn view_help<'a>(app: &'a App) -> Element<'a, Message> {
    let mut rows = column![].spacing(6).padding(Padding::from([12, 24]));
    for spec in COMMANDS {
        let keys = if spec.default_keys.is_empty() {
            "M-x"
        } else {
            spec.default_keys
        };
        rows = rows.push(row![
            text(format!("{keys:<12}"))
                .size(13)
                .color(PHOSPHOR_GREEN)
                .font(Font::MONOSPACE),
            text(format!("{:<20}", spec.name))
                .size(13)
                .color(CARD_PURPLE)
                .font(Font::MONOSPACE),
            text(spec.doc).size(13).color(CONSOLE_SOFT),
        ]);
    }
    column![
        view_subview_header(app),
        scrollable(rows).width(Length::Fill).height(Length::Fill),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn view_minibuffer_bar<'a>(app: &'a App) -> Element<'a, Message> {
    let content: Element<'a, Message> = match &app.minibuffer {
        MinibufferMode::CommandPalette { input, .. } => row![
            text("M-x ").size(13).color(CARD_PURPLE).font(Font::MONOSPACE),
            text(input.as_str()).size(13).color(CONSOLE_LIGHT).font(Font::MONOSPACE),
            text("▏").size(13).color(PHOSPHOR_GREEN).font(Font::MONOSPACE),
        ]
        .into(),
        MinibufferMode::Prompt { prompt, input, .. } => row![
            text(prompt.as_str()).size(13).color(CARD_PURPLE).font(Font::MONOSPACE),
            text(input.as_str()).size(13).color(CONSOLE_LIGHT).font(Font::MONOSPACE),
            text("▏").size(13).color(PHOSPHOR_GREEN).font(Font::MONOSPACE),
        ]
        .into(),
        MinibufferMode::Inactive => {
            if let Some(pending) = app.keymap.pending_display() {
                text(format!("{pending}-"))
                    .size(13)
                    .color(CARD_PURPLE)
                    .font(Font::MONOSPACE)
                    .into()
            } else if !app.echo_message.is_empty() {
                let col = if app.echo_is_error {
                    ERROR_ROSE
                } else {
                    CONSOLE_SOFT
                };
                text(app.echo_message.as_str())
                    .size(13)
                    .color(col)
                    .font(Font::MONOSPACE)
                    .into()
            } else {
                text("SPC play/pause · v playing · r recent · p playlist · M-x commands · C-g cancel")
                    .size(12)
                    .color(CONSOLE_DIM)
                    .font(Font::MONOSPACE)
                    .into()
            }
        }
    };

    container(content)
        .width(Length::Fill)
        .padding(Padding::from([6, 16]))
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgb(0.03, 0.03, 0.04))),
            border: Border {
                color: SUB_DIVIDER,
                width: 1.0,
                radius: 0.0.into(),
            },
            ..Default::default()
        })
        .into()
}

fn view_command_palette<'a>(input: &'a str, selected: usize) -> Element<'a, Message> {
    let matches = filter_commands(input);
    let mut col = column![].spacing(2).padding(8);

    if matches.is_empty() {
        col = col.push(
            text("  (无匹配命令)")
                .size(13)
                .color(CONSOLE_DIM)
                .font(Font::MONOSPACE),
        );
    } else {
        for (i, spec) in matches.iter().take(10).enumerate() {
            let is_sel = i == selected;
            let keys = if spec.default_keys.is_empty() {
                ""
            } else {
                spec.default_keys
            };
            let id = spec.id;
            col = col.push(
                button(row![
                    text(format!("{:<20}", spec.name))
                        .size(13)
                        .color(if is_sel { PHOSPHOR_GREEN } else { CONSOLE_LIGHT })
                        .font(Font::MONOSPACE),
                    text(format!("{keys:<10}"))
                        .size(12)
                        .color(CARD_PURPLE)
                        .font(Font::MONOSPACE),
                    text(spec.doc).size(12).color(CONSOLE_SOFT),
                ])
                .width(Length::Fill)
                .padding([5, 10])
                .style(move |_theme, status| {
                    let bg = if is_sel || matches!(status, button::Status::Hovered) {
                        Some(Background::Color(SELECT_BG))
                    } else {
                        None
                    };
                    button::Style {
                        background: bg,
                        text_color: CONSOLE_LIGHT,
                        border: Border::default(),
                        ..Default::default()
                    }
                })
                .on_press(Message::PaletteExecute(id)),
            );
        }
    }

    let panel: Container<'a, Message> = container(col)
        .width(Length::Fixed(640.0))
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgb(0.04, 0.04, 0.06))),
            border: Border {
                color: CARD_PURPLE,
                width: 1.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        });

    container(panel)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Bottom)
        .padding(Padding {
            top: 0.0,
            right: 20.0,
            bottom: 42.0,
            left: 20.0,
        })
        .into()
}
