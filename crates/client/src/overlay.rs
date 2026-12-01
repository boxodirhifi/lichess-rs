use super::*;

/// `3+2` style label for a `(limit, increment)` time control in seconds.
pub(super) fn clock_label((limit, increment): (u32, u32)) -> String {
    match (limit % 60, limit / 60) {
        (0, minutes) => format!("{minutes}+{increment}"),
        _ => format!("{limit}s+{increment}"),
    }
}

pub(super) fn format_clock(secs: f64) -> String {
    let secs = secs.max(0.0) as u64;
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// Screen centre of a board square for the extra-piece pass.
pub(super) fn piece_center(offset: (f32, f32), sq: f32, square: Square) -> (f32, f32) {
    (
        offset.0 + (square.file().to_u32() as f32 + 0.5) * sq,
        offset.1 + (7.0 - square.rank().to_u32() as f32 + 0.5) * sq,
    )
}

/// How many captured-piece icons fit in the row from `start` to `end`.
/// Truncates instead of colliding with the clock.
pub(super) fn tray_fit(start: f32, end: f32, count: usize, icon: f32, gap: f32) -> usize {
    let mut fit = 0;
    let mut x = start;
    while fit < count && x + icon <= end {
        fit += 1;
        x += icon + gap;
    }
    fit
}

/// Clock text with the material lead appended for the leading side.
pub(super) fn clock_with_advantage(secs: f64, advantage: i32) -> String {
    if advantage > 0 {
        format!("{} +{}", format_clock(secs), advantage)
    } else {
        format_clock(secs)
    }
}

/// One player bar above/below the board (Live and Play modes).
pub(super) struct PlayerBar {
    pub(super) label: String,
    /// Clock text, carrying "+N" for the side that leads on material.
    pub(super) clock: String,
    /// Opponent-coloured pieces this player captured, in tray order.
    pub(super) captured: Vec<Role>,
    /// Text baseline.
    pub(super) y: f32,
}

/// Coordinates are tinted with the opposite colour of the square they sit on,
/// so they always contrast — the same trick Lichess and Chess.com use. The
/// tints follow the active [`ui::BoardTheme`], so every palette stays legible.
pub(super) fn coord_color(theme: ui::BoardTheme, file: u8, rank: u8) -> [f32; 4] {
    let (light, dark) = theme.colors();
    // a1 is dark; a square is light when file + rank is odd.
    let c = if (file as u32 + rank as u32) % 2 == 1 {
        dark
    } else {
        light
    };
    [c[0], c[1], c[2], 1.0]
}

impl App {
    pub(super) fn build_texts(&self) -> Vec<renderer::TextElement> {
        // The challenge panel is modal: drawing the board's coordinates,
        // bars or history through it would look broken, so it owns the whole
        // text pass while open.
        if self.ui.challenge_open() {
            return self.challenge_texts();
        }
        let mut texts = Vec::new();
        self.push_coordinates(&mut texts);
        self.push_player_bars(&mut texts);
        self.push_pocket_badges(&mut texts);
        self.push_move_history(&mut texts);
        self.push_control_texts(&mut texts);
        texts
    }

    /// Text for the challenge dialog, positioned from `ui`'s geometry. The
    /// panel quads draw over the board; this text draws over the quads.
    pub(super) fn challenge_texts(&self) -> Vec<renderer::TextElement> {
        let mut texts = Vec::new();
        let Some(panel) = self.ui.challenge_panel() else {
            return texts;
        };
        let white = [0.96, 0.96, 0.96, 1.0];
        let muted = [0.66, 0.66, 0.69, 1.0];
        let error = [0.97, 0.55, 0.48, 1.0];
        let base = (panel.panel.w * 0.036).clamp(12.0, 17.0);
        let title_size = (panel.panel.w * 0.055).clamp(16.0, 24.0);
        let centered = |rect: &ui::Rect| rect.y + rect.h * 0.5 + base * 0.35;
        let left = panel.opponent.x;

        texts.push(renderer::TextElement {
            text: "New challenge".to_string(),
            x: left,
            y: panel.opponent.y - title_size * 0.9,
            size: title_size,
            color: white,
            align: renderer::TextAlign::Left,
            shadow: false,
        });

        let opponent = self.challenge_opponent.trim();
        texts.push(renderer::TextElement {
            text: if opponent.is_empty() {
                "Username (blank = random)".to_string()
            } else {
                opponent.to_string()
            },
            x: left + panel.opponent.h * 0.35,
            y: centered(&panel.opponent),
            size: base,
            color: if opponent.is_empty() { muted } else { white },
            align: renderer::TextAlign::Left,
            shadow: false,
        });
        // Field label, drawn small above the input.
        texts.push(renderer::TextElement {
            text: "Opponent".to_string(),
            x: left,
            y: panel.opponent.y - base * 0.45,
            size: base * 0.8,
            color: muted,
            align: renderer::TextAlign::Left,
            shadow: false,
        });

        for (i, rect) in panel.clocks.iter().enumerate() {
            texts.push(renderer::TextElement {
                text: clock_label(ui::CHALLENGE_CLOCKS[i]),
                x: rect.x + rect.w * 0.5,
                y: centered(rect),
                size: base,
                color: white,
                align: renderer::TextAlign::Center,
                shadow: false,
            });
        }
        for (i, rect) in panel.colors.iter().enumerate() {
            texts.push(renderer::TextElement {
                text: ui::CHALLENGE_COLORS[i].to_string(),
                x: rect.x + rect.w * 0.5,
                y: centered(rect),
                size: base,
                color: white,
                align: renderer::TextAlign::Center,
                shadow: false,
            });
        }
        for (rect, label) in [(panel.cancel, "Cancel"), (panel.create, "Create")] {
            texts.push(renderer::TextElement {
                text: label.to_string(),
                x: rect.x + rect.w * 0.5,
                y: centered(&rect),
                size: base,
                color: white,
                align: renderer::TextAlign::Center,
                shadow: false,
            });
        }

        let (status, color) = match &self.challenge_error {
            Some(message) => (message.as_str(), error),
            None if self.challenge_opponent.trim().is_empty() => {
                ("Rated random - Enter to search", muted)
            }
            None => ("Unrated challenge - Enter to send - Esc to cancel", muted),
        };
        texts.push(renderer::TextElement {
            text: status.to_string(),
            x: panel.status.x,
            y: centered(&panel.status),
            size: base * 0.85,
            color,
            align: renderer::TextAlign::Left,
            shadow: false,
        });
        texts
    }

    /// Labels for the Takeback / Draw / Resign row and the last action notice.
    pub(super) fn push_control_texts(&self, out: &mut Vec<renderer::TextElement>) {
        if self.mode != Mode::Play {
            return;
        }
        let controls = self.ui.controls();
        for button in controls {
            let label = match button.kind {
                ui::ControlKind::Takeback => "Takeback",
                ui::ControlKind::Draw => "Draw",
                ui::ControlKind::Resign => "Resign",
            };
            let size = (button.rect.h * 0.42).clamp(10.0, 16.0);
            out.push(renderer::TextElement {
                text: label.to_string(),
                x: button.rect.x + button.rect.w * 0.5,
                y: button.rect.y + button.rect.h * 0.5 + size * 0.35,
                size,
                color: [0.96, 0.96, 0.96, 1.0],
                align: renderer::TextAlign::Center,
                shadow: false,
            });
        }
        if let (Some(notice), Some(first)) = (&self.online_notice, controls.first()) {
            let size = (first.rect.h * 0.36).clamp(10.0, 14.0);
            out.push(renderer::TextElement {
                text: notice.clone(),
                x: self.ui.board_offset().0 + self.ui.square_size() * 8.0,
                y: first.rect.y + first.rect.h * 0.5 + size * 0.35,
                size,
                color: [0.85, 0.85, 0.82, 1.0],
                align: renderer::TextAlign::Right,
                shadow: false,
            });
        }
    }

    /// The two player bars (black above the board, white below) for the mode
    /// being displayed, with clocks and captured material. Local play has no
    /// bars, so it returns `None`.
    pub(super) fn player_bars(&self) -> Option<[PlayerBar; 2]> {
        let sq = self.ui.square_size();
        if sq <= 0.0 {
            return None;
        }
        let board_px = sq * 8.0;
        let (_, oy) = self.ui.board_offset();
        let font_size = (sq * 0.35).max(14.0);
        let top_y = oy - font_size * 0.4;
        let bottom_y = oy + board_px + font_size * 1.1;

        let (black_label, white_label, black_clock, white_clock, board) = match self.mode {
            Mode::Local => return None,
            Mode::Live => {
                let info = self.live_info.as_ref()?;
                let board = self.live_board.as_ref().unwrap_or(&self.board);
                // Freeze the clocks once the game is over so they don't drain.
                let elapsed = if info.game_over {
                    0.0
                } else {
                    info.last_update.elapsed().as_secs_f64()
                };
                let white_clock = if info.side_to_move == Color::White {
                    (info.white_clock - elapsed).max(0.0)
                } else {
                    info.white_clock
                };
                let black_clock = if info.side_to_move == Color::Black {
                    (info.black_clock - elapsed).max(0.0)
                } else {
                    info.black_clock
                };
                (
                    format!("{} ({})", info.black_name, info.black_rating),
                    format!("{} ({})", info.white_name, info.white_rating),
                    black_clock,
                    white_clock,
                    board,
                )
            }
            Mode::Play => {
                let game = self.online_game()?;
                let elapsed = if game.game_over {
                    0.0
                } else {
                    game.last_update.elapsed().as_secs_f64()
                };
                let white_clock = if game.board.turn() == Color::White {
                    (game.white_clock - elapsed).max(0.0)
                } else {
                    game.white_clock
                };
                let black_clock = if game.board.turn() == Color::Black {
                    (game.black_clock - elapsed).max(0.0)
                } else {
                    game.black_clock
                };
                let mine = |name: &str| {
                    self.my_username
                        .as_deref()
                        .is_some_and(|user| user.eq_ignore_ascii_case(name))
                };
                let star = |name: &str| if mine(name) { " *" } else { "" };
                (
                    format!(
                        "{} ({}){}",
                        game.black_name,
                        game.black_rating,
                        star(&game.black_name)
                    ),
                    format!(
                        "{} ({}){}",
                        game.white_name,
                        game.white_rating,
                        star(&game.white_name)
                    ),
                    black_clock,
                    white_clock,
                    &game.board,
                )
            }
        };

        // Count-diff against the variant's start: black's missing pieces are
        // what White captured, and vice versa.
        let captures = Captures::of(board);
        Some([
            PlayerBar {
                label: black_label,
                clock: clock_with_advantage(black_clock, (-captures.advantage).max(0)),
                captured: captures.by_black,
                y: top_y,
            },
            PlayerBar {
                label: white_label,
                clock: clock_with_advantage(white_clock, captures.advantage.max(0)),
                captured: captures.by_white,
                y: bottom_y,
            },
        ])
    }

    pub(super) fn push_player_bars(&self, texts: &mut Vec<renderer::TextElement>) {
        let Some(bars) = self.player_bars() else {
            return;
        };
        let sq = self.ui.square_size();
        let font_size = (sq * 0.35).max(14.0);
        let (ox, _) = self.ui.board_offset();
        let left = ox;
        let right = ox + sq * 8.0;
        let white = [1.0, 1.0, 1.0, 1.0];

        for bar in bars {
            texts.push(renderer::TextElement {
                text: bar.label,
                x: left,
                y: bar.y,
                size: font_size,
                color: white,
                align: renderer::TextAlign::Left,
                shadow: false,
            });
            texts.push(renderer::TextElement {
                text: bar.clock,
                x: right,
                y: bar.y,
                size: font_size,
                color: white,
                align: renderer::TextAlign::Right,
                shadow: false,
            });
        }
    }

    /// Captured-piece icons for both bars, laid out after the name and kept
    /// clear of the right-aligned clock. Uses the existing `Scene.pieces` path.
    pub(super) fn push_captured_icons(
        &self,
        rend: &renderer::Renderer,
        out: &mut Vec<renderer::PieceElement>,
    ) {
        let Some(bars) = self.player_bars() else {
            return;
        };
        let sq = self.ui.square_size();
        let font_size = (sq * 0.35).max(14.0);
        let (ox, _) = self.ui.board_offset();
        let left = ox;
        let right = ox + sq * 8.0;
        let icon = sq * 0.4;
        let gap = sq * 0.015;
        let pad = font_size * 0.6;

        // Black's bar holds the white pieces it captured, white's the black.
        for (bar, color) in bars.iter().zip([Color::White, Color::Black]) {
            let start = left + rend.text_width(&bar.label, font_size) + pad;
            let end = right - rend.text_width(&bar.clock, font_size) - pad;
            let fit = tray_fit(start, end, bar.captured.len(), icon, gap);
            let mut x = start;
            for role in bar.captured.iter().take(fit) {
                out.push(renderer::PieceElement {
                    role: *role,
                    color,
                    x: x + icon * 0.5,
                    y: bar.y - font_size * 0.33,
                    size: icon,
                    alpha: 1.0,
                });
                x += icon + gap;
            }
        }
    }

    /// Pocket icons for both rows; usable pieces are solid, display-only ones
    /// are dimmed. They use the same `Scene.pieces` path as the promotion menu.
    pub(super) fn push_pocket_icons(&self, out: &mut Vec<renderer::PieceElement>) {
        for color in [Color::Black, Color::White] {
            for p in self.ui.pockets(color) {
                out.push(renderer::PieceElement {
                    role: p.role,
                    color: p.color,
                    x: p.rect.x + p.rect.w * 0.5,
                    y: p.rect.y + p.rect.h * 0.5,
                    size: p.rect.w,
                    alpha: p.alpha(),
                });
            }
        }
    }

    /// `x2` count badges beside grouped pocket pieces, plus an ellipsis when a
    /// row had to be truncated at the board edge.
    pub(super) fn push_pocket_badges(&self, texts: &mut Vec<renderer::TextElement>) {
        let sq = self.ui.square_size();
        if sq <= 0.0 {
            return;
        }
        let size = (sq * 0.22).max(10.0);
        for color in [Color::Black, Color::White] {
            for p in self.ui.pockets(color) {
                let Some(badge) = p.badge() else {
                    continue;
                };
                texts.push(renderer::TextElement {
                    text: badge,
                    x: p.rect.x + p.rect.w + sq * 0.01,
                    y: p.rect.y + p.rect.h * 0.5 + size * 0.35,
                    size,
                    color: [0.92, 0.92, 0.92, if p.interactive { 1.0 } else { 0.5 }],
                    align: renderer::TextAlign::Left,
                    shadow: false,
                });
            }
            if self.ui.pocket_truncated(color) {
                if let Some(last) = self.ui.pockets(color).last() {
                    texts.push(renderer::TextElement {
                        text: "\u{2026}".to_string(),
                        x: self.ui.pocket_end(color),
                        y: last.rect.y + last.rect.h * 0.5 + size * 0.35,
                        size,
                        color: [0.92, 0.92, 0.92, 1.0],
                        align: renderer::TextAlign::Left,
                        shadow: false,
                    });
                }
            }
        }
    }

    /// Recompute the displayed pocket rows from the current position. Run
    /// before layout/render and before hit-testing; it is a cheap, idempotent
    /// derivation, never a second source of truth for pocket contents.
    pub(super) fn sync_pockets(&mut self) {
        let (black, white, black_usable, white_usable) = {
            let board = match self.mode {
                Mode::Live => self.live_board.as_ref().unwrap_or(&self.board),
                Mode::Local => &self.board,
                Mode::Play => self
                    .online_game()
                    .map(|game| &game.board)
                    .unwrap_or(&self.board),
            };
            let (black_usable, white_usable) = match self.mode {
                Mode::Live => (false, false),
                Mode::Local => {
                    let live = !self.local_game_over();
                    (
                        live && board.turn() == Color::Black,
                        live && board.turn() == Color::White,
                    )
                }
                Mode::Play => match &self.online {
                    OnlineState::Active(game)
                        if !game.game_over && game.board.turn() == game.my_color =>
                    {
                        (game.my_color == Color::Black, game.my_color == Color::White)
                    }
                    _ => (false, false),
                },
            };
            (
                pocket_items(board, Color::Black),
                pocket_items(board, Color::White),
                black_usable,
                white_usable,
            )
        };
        self.ui.set_pocket(Color::Black, &black, black_usable);
        self.ui.set_pocket(Color::White, &white, white_usable);
    }

    /// Where the move-history column starts, and its font size, when the
    /// window leaves at least 300 px of spare space to the right of the board.
    pub(super) fn history_panel(&self) -> Option<(f32, f32)> {
        let sq = self.ui.square_size();
        if sq <= 0.0 {
            return None;
        }
        let (ox, _) = self.ui.board_offset();
        // The board is centred, so the right margin equals the left offset.
        if ox < 300.0 {
            return None;
        }
        let font_size = (ox * 0.05).clamp(12.0, 24.0);
        Some((ox + sq * 8.0 + 24.0, font_size))
    }

    /// The last ~30 plies as `1. e4 e5` rows in the spare space right of the
    /// board. Purely informational: no scrolling, no input, no PGN export.
    pub(super) fn push_move_history(&self, texts: &mut Vec<renderer::TextElement>) {
        let Some((x, font_size)) = self.history_panel() else {
            return;
        };
        if self.history.is_empty() {
            return;
        }
        let (_, oy) = self.ui.board_offset();
        let total = self.history.len();
        let mut ply = total.saturating_sub(30);

        // Number from the full history so a truncated window still shows the
        // real move numbers.
        let mut rows: Vec<String> = Vec::new();
        if ply % 2 == 1 {
            rows.push(format!("{}. ... {}", ply / 2 + 1, self.history[ply]));
            ply += 1;
        }
        while ply + 1 < total {
            rows.push(format!(
                "{}. {} {}",
                ply / 2 + 1,
                self.history[ply],
                self.history[ply + 1]
            ));
            ply += 2;
        }
        if ply < total {
            rows.push(format!("{}. {}", ply / 2 + 1, self.history[ply]));
        }

        for (row, line) in rows.into_iter().enumerate() {
            texts.push(renderer::TextElement {
                text: line,
                x,
                y: oy + font_size * (1.0 + row as f32 * 1.45),
                size: font_size,
                color: [0.82, 0.82, 0.82, 1.0],
                align: renderer::TextAlign::Left,
                shadow: false,
            });
        }
    }

    /// The clock display subtracts elapsed time at redraw time — so unless a
    /// redraw is scheduled, clocks would appear frozen between board/network
    /// updates (e.g. all through a 10+0 thinking streak). Returns the next
    /// whole-second boundary on which the tick bar should be redrawn, in both
    /// spectator and online-play mode; `None` when nothing can tick.
    pub(super) fn next_clock_tick(&self) -> Option<Instant> {
        let candidates = [
            match &self.live_info {
                Some(info) if self.mode == Mode::Live && !info.game_over => Some(&info.last_update),
                _ => None,
            },
            match &self.online {
                OnlineState::Active(game) if self.mode == Mode::Play && !game.game_over => {
                    Some(&game.last_update)
                }
                _ => None,
            },
        ];
        candidates
            .into_iter()
            .flatten()
            .map(|last_update| {
                *last_update + Duration::from_secs(last_update.elapsed().as_secs() + 1)
            })
            .min()
    }

    /// Lichess-style in-square coordinates: file letters in the bottom-left
    /// corner of the first-rank squares, rank numbers in the top-right corner
    /// of the h-file squares.
    pub(super) fn push_coordinates(&self, texts: &mut Vec<renderer::TextElement>) {
        let sq = self.ui.square_size();
        if sq <= 0.0 {
            return;
        }
        let (ox, oy) = self.ui.board_offset();
        let size = sq * 0.22;
        let pad = sq * 0.07;

        // Files a-h along the bottom rank (screen row 7).
        for file in 0..8u8 {
            let sq_x = ox + file as f32 * sq;
            let sq_y = oy + 7.0 * sq;
            texts.push(renderer::TextElement {
                text: ((b'a' + file) as char).to_string(),
                x: sq_x + pad,
                y: sq_y + sq - pad,
                size,
                color: coord_color(self.config.board, file, 0),
                align: renderer::TextAlign::Left,
                shadow: false,
            });
        }

        // Ranks 1-8 along the h-file (screen column 7).
        for rank in 0..8u8 {
            let sq_x = ox + 7.0 * sq;
            let sq_y = oy + (7.0 - rank as f32) * sq;
            texts.push(renderer::TextElement {
                text: ((b'1' + rank) as char).to_string(),
                x: sq_x + sq - pad,
                y: sq_y + pad + size,
                size,
                color: coord_color(self.config.board, 7, rank),
                align: renderer::TextAlign::Right,
                shadow: false,
            });
        }
    }
}
