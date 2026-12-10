//! Ported from `coding-agent/src/modes/interactive/components/armin.ts`.

use std::rc::Rc;
use std::time::{Duration, Instant};

use pi_js_compat::{js_format, js_json::JsString};
use pi_tui::tui::Component;

use crate::modes::interactive::theme::{ThemeColor, with_theme};
use crate::utils::random::{random_f64, random_index};

// XBM image: 31x36 pixels, LSB first, 1=background, 0=foreground.
const WIDTH: usize = 31;
const HEIGHT: usize = 36;
const BITS: [u8; 144] = [
    0xff, 0xff, 0xff, 0x7f, 0xff, 0xf0, 0xff, 0x7f, 0xff, 0xed, 0xff, 0x7f, 0xff, 0xdb, 0xff, 0x7f, 0xff, 0xb7, 0xff,
    0x7f, 0xff, 0x77, 0xfe, 0x7f, 0x3f, 0xf8, 0xfe, 0x7f, 0xdf, 0xff, 0xfe, 0x7f, 0xdf, 0x3f, 0xfc, 0x7f, 0x9f, 0xc3,
    0xfb, 0x7f, 0x6f, 0xfc, 0xf4, 0x7f, 0xf7, 0x0f, 0xf7, 0x7f, 0xf7, 0xff, 0xf7, 0x7f, 0xf7, 0xff, 0xe3, 0x7f, 0xf7,
    0x07, 0xe8, 0x7f, 0xef, 0xf8, 0x67, 0x70, 0x0f, 0xff, 0xbb, 0x6f, 0xf1, 0x00, 0xd0, 0x5b, 0xfd, 0x3f, 0xec, 0x53,
    0xc1, 0xff, 0xef, 0x57, 0x9f, 0xfd, 0xee, 0x5f, 0x9f, 0xfc, 0xae, 0x5f, 0x1f, 0x78, 0xac, 0x5f, 0x3f, 0x00, 0x50,
    0x6c, 0x7f, 0x00, 0xdc, 0x77, 0xff, 0xc0, 0x3f, 0x78, 0xff, 0x01, 0xf8, 0x7f, 0xff, 0x03, 0x9c, 0x78, 0xff, 0x07,
    0x8c, 0x7c, 0xff, 0x0f, 0xce, 0x78, 0xff, 0xff, 0xcf, 0x7f, 0xff, 0xff, 0xcf, 0x78, 0xff, 0xff, 0xdf, 0x78, 0xff,
    0xff, 0xdf, 0x7d, 0xff, 0xff, 0x3f, 0x7e, 0xff, 0xff, 0xff, 0x7f,
];

const BYTES_PER_ROW: usize = WIDTH.div_ceil(8);
const DISPLAY_HEIGHT: usize = HEIGHT.div_ceil(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    Typewriter,
    Scanline,
    Rain,
    Fade,
    Crt,
    Glitch,
    Dissolve,
}

const EFFECTS: [Effect; 7] = [
    Effect::Typewriter,
    Effect::Scanline,
    Effect::Rain,
    Effect::Fade,
    Effect::Crt,
    Effect::Glitch,
    Effect::Dissolve,
];

#[derive(Clone, Copy)]
struct Drop {
    y: isize,
    settled: usize,
}

enum EffectState {
    Typewriter { pos: usize },
    Scanline { row: usize },
    Rain { drops: Vec<Drop> },
    Fade { positions: Vec<(usize, usize)>, idx: usize },
    Crt { expansion: usize },
    Glitch { phase: usize, glitch_frames: usize },
    Dissolve { positions: Vec<(usize, usize)>, idx: usize },
}

fn get_pixel(x: usize, y: usize) -> bool {
    if y >= HEIGHT {
        return false;
    }
    let byte_index = y * BYTES_PER_ROW + x / 8;
    let bit_index = x % 8;
    ((BITS[byte_index] >> bit_index) & 1) == 0
}

fn get_char(x: usize, row: usize) -> &'static str {
    let upper = get_pixel(x, row * 2);
    let lower = get_pixel(x, row * 2 + 1);
    match (upper, lower) {
        (true, true) => "\u{2588}",
        (true, false) => "\u{2580}",
        (false, true) => "\u{2584}",
        (false, false) => " ",
    }
}

fn build_final_grid() -> Vec<Vec<JsString>> {
    (0..DISPLAY_HEIGHT)
        .map(|row| (0..WIDTH).map(|x| get_char(x, row).into()).collect())
        .collect()
}

fn empty_grid() -> Vec<Vec<JsString>> {
    vec![vec![JsString::from(" "); WIDTH]; DISPLAY_HEIGHT]
}

fn shuffled_positions() -> Vec<(usize, usize)> {
    let mut positions: Vec<(usize, usize)> = (0..DISPLAY_HEIGHT)
        .flat_map(|row| (0..WIDTH).map(move |x| (row, x)))
        .collect();
    for index in (1..positions.len()).rev() {
        let swap = random_index(index + 1);
        positions.swap(index, swap);
    }
    positions
}

fn random_rain_drops() -> Vec<Drop> {
    (0..WIDTH)
        .map(|_| Drop {
            y: -((random_f64() * (DISPLAY_HEIGHT * 2) as f64).floor() as isize),
            settled: 0,
        })
        .collect()
}

fn random_noise_grid() -> Vec<Vec<JsString>> {
    let characters = [
        " ", "\u{2591}", "\u{2592}", "\u{2593}", "\u{2588}", "\u{2580}", "\u{2584}",
    ];
    (0..DISPLAY_HEIGHT)
        .map(|_| {
            (0..WIDTH)
                .map(|_| characters[random_index(characters.len())].into())
                .collect()
        })
        .collect()
}

/// "Armin says hi" animated XBM easter egg.
pub struct ArminComponent {
    request_render: Rc<dyn Fn()>,
    effect: Effect,
    final_grid: Vec<Vec<JsString>>,
    current_grid: Vec<Vec<JsString>>,
    effect_state: EffectState,
    cached_lines: Vec<JsString>,
    cached_width: Option<usize>,
    grid_version: usize,
    cached_version: Option<usize>,
    interval: Duration,
    next_tick: Option<Instant>,
}

impl ArminComponent {
    pub fn new(request_render: Rc<dyn Fn()>) -> Self {
        let effect = EFFECTS[random_index(EFFECTS.len())];
        let final_grid = build_final_grid();
        let current_grid = empty_grid();
        let interval = Duration::from_secs_f64(1.0 / if effect == Effect::Glitch { 60.0 } else { 30.0 });
        let mut component = Self {
            request_render,
            effect,
            final_grid,
            current_grid,
            effect_state: EffectState::Scanline { row: 0 },
            cached_lines: Vec::new(),
            cached_width: None,
            grid_version: 0,
            cached_version: None,
            interval,
            next_tick: Some(Instant::now() + interval),
        };
        component.init_effect();
        component
    }

    pub fn effect(&self) -> &'static str {
        match self.effect {
            Effect::Typewriter => "typewriter",
            Effect::Scanline => "scanline",
            Effect::Rain => "rain",
            Effect::Fade => "fade",
            Effect::Crt => "crt",
            Effect::Glitch => "glitch",
            Effect::Dissolve => "dissolve",
        }
    }

    pub fn is_running(&self) -> bool {
        self.next_tick.is_some()
    }

    pub fn current_grid(&self) -> &[Vec<JsString>] {
        &self.current_grid
    }

    /// Advance the animation when the frame deadline passed.
    pub fn poll(&mut self, now: Instant) -> bool {
        let Some(next_tick) = self.next_tick else {
            return false;
        };
        if now < next_tick {
            return false;
        }

        let done = self.tick_effect();
        self.update_display();
        (self.request_render)();
        if done {
            self.stop_animation();
        } else {
            self.next_tick = Some(next_tick + self.interval);
        }
        true
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.next_tick
    }

    fn stop_animation(&mut self) {
        self.next_tick = None;
    }

    pub fn dispose(&mut self) {
        self.stop_animation();
    }

    fn init_effect(&mut self) {
        self.effect_state = match self.effect {
            Effect::Typewriter => EffectState::Typewriter { pos: 0 },
            Effect::Scanline => EffectState::Scanline { row: 0 },
            Effect::Rain => EffectState::Rain {
                drops: random_rain_drops(),
            },
            Effect::Fade => EffectState::Fade {
                positions: shuffled_positions(),
                idx: 0,
            },
            Effect::Crt => EffectState::Crt { expansion: 0 },
            Effect::Glitch => EffectState::Glitch {
                phase: 0,
                glitch_frames: 8,
            },
            Effect::Dissolve => {
                self.current_grid = random_noise_grid();
                EffectState::Dissolve {
                    positions: shuffled_positions(),
                    idx: 0,
                }
            }
        };
    }

    fn tick_effect(&mut self) -> bool {
        match &mut self.effect_state {
            EffectState::Typewriter { pos } => Self::tick_typewriter(&mut self.current_grid, &self.final_grid, pos),
            EffectState::Scanline { row } => {
                if *row >= DISPLAY_HEIGHT {
                    return true;
                }
                self.current_grid[*row] = self.final_grid[*row].clone();
                *row += 1;
                false
            }
            EffectState::Rain { drops } => Self::tick_rain(&mut self.current_grid, &self.final_grid, drops),
            EffectState::Fade { positions, idx } => {
                Self::reveal_pixels(&mut self.current_grid, &self.final_grid, positions, idx, 15)
            }
            EffectState::Crt { expansion } => Self::tick_crt(&mut self.current_grid, &self.final_grid, expansion),
            EffectState::Glitch { phase, glitch_frames } => {
                if *phase >= *glitch_frames {
                    self.current_grid = self.final_grid.clone();
                    return true;
                }
                self.current_grid = self
                    .final_grid
                    .iter()
                    .map(|row| Self::glitch_row(row, &self.final_grid))
                    .collect();
                *phase += 1;
                false
            }
            EffectState::Dissolve { positions, idx } => {
                Self::reveal_pixels(&mut self.current_grid, &self.final_grid, positions, idx, 20)
            }
        }
    }

    fn tick_typewriter(current_grid: &mut [Vec<JsString>], final_grid: &[Vec<JsString>], pos: &mut usize) -> bool {
        let mut position = *pos;
        for _ in [(); 3] {
            let row = position / WIDTH;
            let x = position % WIDTH;
            if row >= DISPLAY_HEIGHT {
                return true;
            }
            current_grid[row][x] = final_grid[row][x].clone();
            position += 1;
        }
        *pos = position;
        false
    }

    fn tick_crt(current_grid: &mut Vec<Vec<JsString>>, final_grid: &[Vec<JsString>], expansion: &mut usize) -> bool {
        let mid_row = DISPLAY_HEIGHT / 2;
        *current_grid = empty_grid();
        let top = mid_row as isize - *expansion as isize;
        let bottom = mid_row + *expansion;
        let start = top.max(0) as usize;
        let end = bottom.min(DISPLAY_HEIGHT - 1);
        if start <= end {
            current_grid[start..=end].clone_from_slice(&final_grid[start..=end]);
        }
        *expansion += 1;
        *expansion > DISPLAY_HEIGHT
    }

    fn reveal_pixels(
        current_grid: &mut [Vec<JsString>],
        final_grid: &[Vec<JsString>],
        positions: &[(usize, usize)],
        idx: &mut usize,
        count: usize,
    ) -> bool {
        for _ in std::iter::repeat_n((), count) {
            let Some(&(row, x)) = positions.get(*idx) else {
                return true;
            };
            current_grid[row][x] = final_grid[row][x].clone();
            *idx += 1;
        }
        false
    }

    fn glitch_row(row: &[JsString], final_grid: &[Vec<JsString>]) -> Vec<JsString> {
        let offset = (random_f64() * 7.0).floor() as isize - 3;
        if random_f64() < 0.3 {
            let split = if offset >= 0 {
                offset as usize
            } else {
                (row.len() as isize + offset) as usize
            };
            let mut shifted = row.to_vec();
            shifted.rotate_left(split);
            shifted.truncate(WIDTH);
            return shifted;
        }
        if random_f64() < 0.2 {
            return final_grid[random_index(DISPLAY_HEIGHT)].clone();
        }
        row.to_vec()
    }

    fn tick_rain(current_grid: &mut Vec<Vec<JsString>>, final_grid: &[Vec<JsString>], drops: &mut [Drop]) -> bool {
        let mut all_settled = true;
        *current_grid = empty_grid();
        for (x, drop) in drops.iter_mut().enumerate() {
            let mut row = DISPLAY_HEIGHT as isize - 1;
            while row >= (DISPLAY_HEIGHT as isize - drop.settled as isize) {
                if row >= 0 {
                    current_grid[row as usize][x] = final_grid[row as usize][x].clone();
                }
                row -= 1;
            }
            if drop.settled >= DISPLAY_HEIGHT {
                continue;
            }
            all_settled = false;
            Self::advance_drop(current_grid, final_grid, x, drop);
        }
        all_settled
    }

    fn advance_drop(current_grid: &mut [Vec<JsString>], final_grid: &[Vec<JsString>], x: usize, drop: &mut Drop) {
        let target_row = (0..DISPLAY_HEIGHT - drop.settled)
            .rev()
            .find(|&row| final_grid[row][x] != " ");
        drop.y += 1;
        if drop.y < 0 || drop.y as usize >= DISPLAY_HEIGHT {
            return;
        }
        if let Some(target_row) = target_row.filter(|&row| drop.y as usize >= row) {
            drop.settled = DISPLAY_HEIGHT - target_row;
            drop.y = -((random_f64() * 5.0).floor() as isize) - 1;
        } else {
            current_grid[drop.y as usize][x] = "\u{2593}".into();
        }
    }

    fn update_display(&mut self) {
        self.grid_version += 1;
    }

    fn clip_row(row: &[JsString], available_width: isize) -> JsString {
        let length = row.len() as isize;
        let end = if available_width < 0 {
            (length + available_width).max(0)
        } else {
            available_width.min(length)
        };
        JsString::join(&row[..end as usize], "")
    }
}

impl Component for ArminComponent {
    fn dispose(&mut self) {
        ArminComponent::dispose(self);
    }

    fn render(&mut self, width: usize) -> Vec<JsString> {
        if self.cached_width == Some(width) && self.cached_version == Some(self.grid_version) {
            return self.cached_lines.clone();
        }

        let padding = 1;
        let available_width = width as isize - padding as isize;
        let mut lines: Vec<JsString> = self
            .current_grid
            .iter()
            .map(|row| {
                let clipped = Self::clip_row(row, available_width);
                let pad_right = (width as isize - padding as isize - clipped.len() as isize).max(0) as usize;
                js_format!(
                    " {}{}",
                    with_theme(|theme| theme.fg(ThemeColor::Accent, &clipped)),
                    " ".repeat(pad_right)
                )
            })
            .collect();

        let message = "ARMIN SAYS HI";
        let message_pad_right = (width as isize - padding as isize - message.len() as isize).max(0) as usize;
        lines.push(js_format!(
            " {}{}",
            with_theme(|theme| theme.fg(ThemeColor::Accent, message)),
            " ".repeat(message_pad_right)
        ));

        self.cached_lines = lines.clone();
        self.cached_width = Some(width);
        self.cached_version = Some(self.grid_version);
        lines
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.cached_width = None;
    }
}
