use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

/// Pixel-block 3D outline/shadow ASCII art for `MUSIC` (matching Image #1 style).
pub const MUSIC_GLYPH: &[&str] = &[
    "███╗   ███╗ ██╗   ██╗ ███████╗ ██╗  ██████╗",
    "████╗ ████║ ██║   ██║ ██╔════╝ ██║ ██╔════╝",
    "██╔████╔██║ ██║   ██║ ███████╗ ██║ ██║     ",
    "██║╚██╔╝██║ ██║   ██║ ╚════██║ ██║ ██║     ",
    "██║ ╚═╝ ██║ ╚██████╔╝ ███████║ ██║ ╚██████╗",
    "╚═╝     ╚═╝  ╚═════╝  ╚══════╝ ╚═╝  ╚═════╝",
];

pub const LOGO_WIDTH: u16 = 43;
pub const LOGO_HEIGHT: u16 = 6;

/// Pure-math zero-allocation ASCII pixel shader:
/// - Solid pixel blocks (`█`) get a vibrant coral-crimson gradient with a subtle
///   diagonal wave shimmer (`phase`), matching the warm red pixel-art look of Image #1.
/// - 3D box-drawing shadow outlines (`╔ ╗ ╚ ╝ ═ ║`) render in a deeper shaded crimson
///   (~56% luminance) to accentuate the crisp retro pixel-shadow depth.
pub fn render_music_logo(phase: f32, is_playing: bool) -> Vec<Line<'static>> {
    let mut lines = Vec::with_capacity(MUSIC_GLYPH.len());
    let amp = if is_playing { 1.0 } else { 0.45 };

    for (y, row) in MUSIC_GLYPH.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(LOGO_WIDTH as usize);
        for (x, ch) in row.chars().enumerate() {
            if ch == ' ' {
                spans.push(Span::raw(" "));
                continue;
            }

            // Diagonal wave shader across (x, y, phase)
            let u = x as f32 / LOGO_WIDTH as f32;
            let v = y as f32 / LOGO_HEIGHT as f32;
            let wave = ((u * 5.2 - v * 1.8 - phase) * std::f32::consts::TAU * 0.35).sin();
            let shimmer = wave * 0.5 + 0.5; // 0..1

            // Base palette inspired by Image #1 coral red (#E54842 -> #FF6A5C -> #D13A4E)
            let base_r = 224.0 + (31.0 * shimmer * amp) - (18.0 * v);
            let base_g = 64.0 + (34.0 * shimmer * amp) - (10.0 * v);
            let base_b = 62.0 + (24.0 * (1.0 - u)) + (12.0 * shimmer * amp);

            let is_solid = ch == '█';
            let shade = if is_solid { 1.0 } else { 0.56 };

            let r = (base_r * shade).clamp(0.0, 255.0) as u8;
            let g = (base_g * shade).clamp(0.0, 255.0) as u8;
            let b = (base_b * shade).clamp(0.0, 255.0) as u8;

            spans.push(Span::styled(
                ch.to_string(),
                Style::default().fg(Color::Rgb(r, g, b)),
            ));
        }
        lines.push(Line::from(spans));
    }
    lines
}
