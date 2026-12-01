use shakmaty::fen::Fen;
use shakmaty::san::San;
use shakmaty::uci::UciMove;
use shakmaty::variant::{
    Antichess, Atomic, Crazyhouse, Horde, KingOfTheHill, RacingKings, ThreeCheck, Variant,
    VariantPosition,
};
use shakmaty::FromSetup;
use shakmaty::{CastlingMode, Chess, Color, KnownOutcome, Move, Outcome, Position, Role, Square};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

mod boards;
mod config;
mod net;
mod online;
mod overlay;
mod permissions;

use boards::*;
use net::*;
use online::*;
use overlay::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Local,
    Live,
    /// Online play through the Board API (challenge a friend and play).
    Play,
}

struct LiveGameInfo {
    white_name: String,
    black_name: String,
    white_rating: u32,
    black_rating: u32,
    white_clock: f64,
    black_clock: f64,
    side_to_move: Color,
    last_update: Instant,
    game_over: bool,
}

struct App {
    /// Event proxy for spawning online-play workers; `None` in unit tests.
    proxy: Option<EventLoopProxy<NetEvent>>,
    renderer: Option<renderer::Renderer>,
    window: Option<Arc<Window>>,
    ui: ui::UI,
    board: VariantPosition,
    live_board: Option<VariantPosition>,
    live_info: Option<LiveGameInfo>,
    mode: Mode,
    cursor_pos: (f64, f64),
    side: Color,
    token: Option<lichess::Token>,
    api: lichess::ApiClient,
    my_username: Option<String>,
    online: OnlineState,
    /// Text in the challenge panel's opponent field.
    challenge_opponent: String,
    /// Validation/token error shown inside the open challenge panel.
    challenge_error: Option<String>,
    /// Transient result of a takeback/draw/resign request.
    online_notice: Option<String>,
    /// SAN of every move seen in the current game, oldest first. Rebuilt only
    /// from applied/derived moves; cleared on a new game or a mode switch.
    history: Vec<String>,
    /// Transient Atomic blast; `None` when idle and in every other variant.
    explosion: Option<Explosion>,
    /// Active theme selection (board palette + SVG piece set).
    config: config::Config,
    /// Where the loaded config came from; `None` in tests and when neither
    /// XDG_CONFIG_HOME nor HOME is set (hot-reload is then unavailable).
    config_path: Option<PathBuf>,
}

fn color_name(color: Color) -> &'static str {
    match color {
        Color::White => "White",
        Color::Black => "Black",
    }
}

/// Human text for a variant-specific ending: the variant names how the game
/// ended; the position's outcome names who won.
fn variant_end_text(board: &VariantPosition) -> String {
    let result = match board.outcome() {
        Outcome::Known(KnownOutcome::Decisive { winner }) => {
            format!("{} wins", color_name(winner))
        }
        Outcome::Known(KnownOutcome::Draw) => "draw".to_string(),
        Outcome::Unknown => "game over".to_string(),
    };
    let how = match board.variant() {
        Variant::Atomic => "King exploded",
        Variant::Antichess => "All pieces given away",
        Variant::KingOfTheHill => "King in the centre",
        Variant::ThreeCheck => "Third check delivered",
        Variant::RacingKings => "Race finished",
        Variant::Horde => "Horde defeated",
        Variant::Chess | Variant::Crazyhouse => "Variant game",
    };
    format!("{} - {}", how, result)
}

impl App {
    fn refresh_check_highlight(&mut self) {
        let checked = if self.board.is_check() {
            self.board.board().king_of(self.side)
        } else {
            None
        };
        self.ui.set_checked_king(checked);
    }

    /// Local play accepts moves until shakmaty says the game is over (or the
    /// 50-move counter has run out).
    fn local_game_over(&self) -> bool {
        self.board.outcome().is_known() || self.board.halfmoves() >= 100
    }

    /// End-of-game banner text, shared by local play and TV spectating.
    /// Derived from shakmaty's outcome and terminal-state predicates — no
    /// local game-status enum: the position is the truth. Variant endings
    /// come first (exploded king, king in the centre, check count, lost
    /// horde …); then the standard checkmate/stalemate/draw branches; the
    /// 50-move rule last.
    fn game_banner(board: &VariantPosition) -> Option<String> {
        if board.is_variant_end() {
            return Some(variant_end_text(board));
        }
        match board.outcome() {
            Outcome::Known(KnownOutcome::Decisive { winner }) => {
                Some(format!("Checkmate - {} wins", color_name(winner)))
            }
            Outcome::Known(KnownOutcome::Draw) => {
                if board.is_stalemate() {
                    Some("Stalemate - Draw".to_string())
                } else if board.is_insufficient_material() {
                    Some("Draw - insufficient material".to_string())
                } else {
                    Some("Draw".to_string())
                }
            }
            Outcome::Unknown => {
                if board.halfmoves() >= 100 {
                    Some("Draw - 50-move rule".to_string())
                } else {
                    None
                }
            }
        }
    }

    fn finish_promotion(&mut self, role: Role) {
        let Some((from, to, _)) = self.ui.close_promotion() else {
            return;
        };
        let mv = self.active_board().and_then(|board| {
            board.legal_moves().into_iter().find(|&mv| {
                mv.from() == Some(from)
                    && move_destination(mv, board) == to
                    && mv.promotion() == Some(role)
            })
        });
        if let Some(mv) = mv {
            self.apply_move(mv);
        }
        self.ui.clear_selection();
    }

    /// Apply a complete move to the active board: bookkeeping for local play,
    /// and a background POST for online play. Either way, the from/to squares
    /// become the last-move highlight (castling maps to the king's destination).
    fn apply_move(&mut self, mv: Move) {
        // Atomic captures need the pre-move position to snapshot the pieces
        // the blast removes. The board is updated immediately either way.
        let atomic_prev = if self.mode == Mode::Local {
            match self.active_board_ref() {
                Some(pos) if pos.variant() == Variant::Atomic && mv.capture().is_some() => {
                    Some(pos.clone())
                }
                _ => None,
            }
        } else {
            None
        };
        let (last, san) = match self.active_board_ref() {
            Some(pos) => (
                mv.from().map(|from| (from, move_destination(mv, pos))),
                Some(San::from_move(pos, mv).to_string()),
            ),
            None => (None, None),
        };
        if self.mode == Mode::Local {
            // A finished local game (or 50-move draw) keeps its final board
            // frozen: no further move is accepted into it, including a
            // promotion picked with the menu still open.
            if self.local_game_over() {
                return;
            }
            self.board.play_unchecked(mv);
            self.side = self.board.turn();
            self.refresh_check_highlight();
            self.explosion = atomic_prev.and_then(|prev| explosion_for(&prev, &self.board, mv));
        } else {
            // Without a token there is nothing to post; leave the board and
            // history untouched rather than showing a move that never left.
            if self.token.is_none() {
                self.online_notice = Some("No API token - cannot play that move".to_string());
                return;
            }
            // Online play is accepted only while the game is still active;
            // a finished or failed board stays exactly as the terminal
            // position left it.
            match &self.online {
                OnlineState::Active(game) if !game.game_over => {}
                _ => return,
            }
            // Optimistic apply: the board advances now and the move is marked
            // pending until the server echoes it (or a rollback arrives).
            if let Some(game) = self.online.active_mut() {
                let uci = mv.to_uci(CastlingMode::Standard).to_string();
                let index = game.server_moves.len();
                game.board.play_unchecked(mv);
                game.pending = Some(PendingMove { uci, index });
            }
            self.post_online_move(mv);
        }
        if let Some(san) = san {
            self.history.push(san);
        }
        self.ui.set_last_move(last);
    }

    /// The board the display is showing, without mutating it.
    fn active_board_ref(&self) -> Option<&VariantPosition> {
        match self.mode {
            Mode::Local => Some(&self.board),
            Mode::Play => self.online_game().map(|game| &game.board),
            Mode::Live => None,
        }
    }

    /// A new TV game was featured: the position and player info keep warming
    /// in the background so switching to Live is instant, but the Live
    /// view's tint, history and blast are cleared only while Live is on
    /// screen — a featured-game rotation must not wipe a Local/Play game's
    /// last-move tint or move history.
    // The payload is the event variant's own fields, passed through whole.
    #[allow(clippy::too_many_arguments)]
    fn on_featured_game(
        &mut self,
        channel: String,
        fen: String,
        white_name: String,
        white_rating: u32,
        black_name: String,
        black_rating: u32,
        white_secs: u32,
        black_secs: u32,
    ) {
        let board = match position_from_fen(&channel, &fen) {
            Some(board) => Some(board),
            None => {
                log::warn!("Dropping unparseable TV fen: {fen}");
                None
            }
        };
        let side = board
            .as_ref()
            .map(|board| board.turn())
            .unwrap_or(Color::White);
        if let Some(board) = board {
            self.live_board = Some(board);
        }
        if self.mode == Mode::Live {
            // A new featured game starts with no previous move.
            self.ui.set_last_move(None);
            self.history.clear();
            self.clear_explosion();
        }
        self.live_info = Some(LiveGameInfo {
            white_name,
            black_name,
            white_rating,
            black_rating,
            white_clock: white_secs as f64,
            black_clock: black_secs as f64,
            side_to_move: side,
            last_update: Instant::now(),
            game_over: false,
        });
    }

    /// A new TV position arrived: derive the single move that produced it from
    /// the previously displayed position and highlight it. TV keeps warming
    /// `live_board` in every mode so switching to Live is instant, but the
    /// derived tint, history and blast belong to the Live view only — a
    /// background stream must never annotate a Local or Play board. When
    /// nothing matches (a missed move, a new game), the highlight is cleared
    /// instead of wrong.
    fn note_live_move(&mut self, board: &VariantPosition) {
        if self.mode != Mode::Live {
            return;
        }
        match self
            .live_board
            .as_ref()
            .and_then(|prev| derive_played_move(prev, board).map(|mv| (mv, prev)))
        {
            Some((mv, prev)) => {
                self.history.push(San::from_move(prev, mv).to_string());
                self.ui
                    .set_last_move(mv.from().map(|from| (from, move_destination(mv, prev))));
                // Background TV keeps running in every mode; only the Live
                // view may turn its captures into a blast.
                self.explosion = explosion_for(prev, board, mv);
            }
            None => {
                self.ui.set_last_move(None);
                self.explosion = None;
            }
        }
    }

    /// Age the current blast by one frame: drop it when the window is over,
    /// otherwise push the eased flash strength into the UI. Idle frames (no
    /// explosion) clear a leftover tint once and cost nothing afterwards.
    fn tick_explosion(&mut self) -> Option<f32> {
        let elapsed = self
            .explosion
            .as_ref()
            .map(|explosion| explosion.start.elapsed().as_secs_f32() * 1000.0);
        let Some(elapsed) = elapsed else {
            self.ui.clear_explosion();
            return None;
        };
        if elapsed >= EXPLOSION_MS {
            self.explosion = None;
            self.ui.clear_explosion();
            return None;
        }
        if let Some(explosion) = &self.explosion {
            self.ui
                .set_explosion(&explosion.squares, explosion_flash(elapsed));
        }
        Some(elapsed)
    }

    fn clear_explosion(&mut self) {
        self.explosion = None;
        self.ui.clear_explosion();
    }

    /// Adopt a freshly loaded config: retint the board, re-rasterize the piece
    /// atlas when the set changed, and remember the selection. Everything is
    /// conditional so a save that only touches one key does the minimum work.
    fn apply_config(&mut self, config: config::Config) {
        if config.board != self.config.board {
            self.ui.set_board_theme(config.board);
        }
        if config.pieces != self.config.pieces {
            if let Some(rend) = self.renderer.as_mut() {
                rend.reload_pieces(config.pieces.name());
            }
        }
        self.config = config;
    }

    fn handle_board_click(&mut self, x: f32, y: f32) {
        if self.mode == Mode::Live {
            return;
        }
        // Pocket geometry follows the displayed board and whose turn it is.
        self.sync_pockets();

        // A click while the promotion menu is open either picks a piece or
        // dismisses the menu and keeps the pawn selected.
        if self.ui.promotion_open() {
            match self.ui.promotion_at(x, y) {
                Some(role) => self.finish_promotion(role),
                None => {
                    self.ui.close_promotion();
                }
            }
            return;
        }

        // Whose move it is, and whether moves are accepted at all: local
        // play accepts everything until the game ends; online play only my
        // side, only while the server says the game is still running.
        let my_turn = match self.mode {
            Mode::Local => !self.local_game_over(),
            Mode::Play => match &self.online {
                OnlineState::Active(game)
                    if !game.game_over && game.board.turn() == game.my_color =>
                {
                    true
                }
                _ => return,
            },
            Mode::Live => unreachable!(),
        };

        // A usable pocket piece starts a drop selection: its legal drops come
        // from shakmaty's move list and use the ordinary target tint.
        if let Some((_, role)) = self.ui.pocket_at(x, y) {
            if my_turn {
                let targets = self
                    .active_board_ref()
                    .map(|board| drop_squares(board, role))
                    .unwrap_or_default();
                self.ui.select_pocket(role, targets);
            }
            return;
        }

        let sq = match self.ui.square_at(x, y) {
            Some(sq) => sq,
            None => {
                self.ui.clear_selection();
                return;
            }
        };
        if self.ui.is_move_target(sq) {
            if let Some(role) = self.ui.selected_pocket_piece() {
                // A drop: find the matching `Move::Put` and play it through
                // the same path as board moves.
                if my_turn {
                    let mv = self
                        .active_board_ref()
                        .and_then(|board| find_drop(board, role, sq));
                    if let Some(mv) = mv {
                        self.apply_move(mv);
                    }
                }
                self.ui.clear_selection();
                return;
            }
            if let Some(from) = self.ui.selected_square() {
                let candidates = self
                    .active_board()
                    .map(|board| {
                        board
                            .legal_moves()
                            .into_iter()
                            .filter(|&mv| {
                                mv.from() == Some(from) && move_destination(mv, board) == sq
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let promotion = candidates.iter().any(|mv| mv.promotion().is_some());
                if promotion && my_turn {
                    // Let the player pick the piece before playing the move.
                    let mover_color = self
                        .active_board()
                        .and_then(|board| board.board().piece_at(from))
                        .map(|piece| piece.color);
                    if let Some(color) = mover_color {
                        self.ui.open_promotion(from, sq, color);
                    }
                    // Keep the pawn selected: picking a non-menu cell then
                    // returns to offering the remaining choices.
                    return;
                } else if let Some(&mv) = candidates.first() {
                    if my_turn {
                        self.apply_move(mv);
                    }
                }
            }
            self.ui.clear_selection();
            return;
        }
        if let Some(piece) = self
            .active_board()
            .and_then(|board| board.board().piece_at(sq))
        {
            if self.can_select_piece(piece.color) {
                let mut targets: Vec<Square> = self
                    .active_board()
                    .map(|board| {
                        board
                            .legal_moves()
                            .into_iter()
                            .filter(|mv| mv.from() == Some(sq))
                            .map(|mv| move_destination(mv, board))
                            .collect()
                    })
                    .unwrap_or_default();
                targets.sort();
                targets.dedup();
                self.ui.select(sq, targets);
                return;
            }
        }
        self.ui.clear_selection();
    }

    /// Selection rules: local play lets you pick either color; online play
    /// only your own pieces, while it is your turn.
    fn can_select_piece(&self, color: Color) -> bool {
        match self.mode {
            Mode::Local => true,
            Mode::Play => match &self.online {
                OnlineState::Active(game) => game.my_color == color,
                _ => false,
            },
            Mode::Live => false,
        }
    }

    /// Left button pressed: run the ordinary click handling, then remember a
    /// drag when that press selected a piece. A press that already played a
    /// move (clicking a highlighted target) clears the selection and so never
    /// starts a drag.
    fn handle_mouse_press(&mut self, x: f32, y: f32) {
        // The challenge panel is modal: it swallows the press so no piece
        // behind it can be selected or dragged.
        if self.ui.challenge_open() {
            self.handle_challenge_click(x, y);
            return;
        }
        // Action buttons sit in the bottom margin, off the board; a press on
        // one sends the request instead of starting a board interaction.
        if let Some(kind) = self.ui.control_at(x, y) {
            self.send_control(kind);
            return;
        }
        self.handle_board_click(x, y);
        if self.mode == Mode::Live {
            return;
        }
        // Pressing a usable pocket piece arms a drop drag; the click above has
        // already selected it and highlighted its legal landing squares.
        if let Some((_, role)) = self.ui.pocket_at(x, y) {
            if self.ui.selected_pocket_piece() == Some(role) {
                self.ui.start_pocket_drag(role, x, y);
            }
            return;
        }
        let Some(sq) = self.ui.square_at(x, y) else {
            return;
        };
        if self.ui.selected_square() == Some(sq) {
            self.ui.start_drag(sq, x, y);
        }
    }

    /// Cursor movement; returns true when a redraw is needed so the dragged
    /// piece follows the pointer.
    fn handle_cursor_moved(&mut self, x: f32, y: f32) -> bool {
        self.cursor_pos = (x as f64, y as f64);
        if !self.ui.is_dragging() {
            return false;
        }
        self.ui.drag_to(x, y)
    }

    /// Left button released: a real drag resolves like a click on the release
    /// square — legal target plays (or opens the promotion menu), anything
    /// else clears the selection. A press/release without movement stays a
    /// plain click and keeps the selection.
    fn handle_mouse_release(&mut self, x: f32, y: f32) -> bool {
        // A panel opened mid-drag (keyboard shortcut) ends the drag without
        // resolving it into a move behind the dialog.
        if self.ui.challenge_open() {
            self.ui.end_drag();
            return false;
        }
        if !self.ui.is_dragging() {
            return false;
        }
        if self.ui.drag_moved() {
            self.handle_board_click(x, y);
        }
        self.ui.end_drag();
        true
    }
}

impl ApplicationHandler<NetEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let attrs = platform::create_window_attrs();
        let window = match event_loop.create_window(attrs) {
            Ok(window) => Arc::new(window),
            Err(e) => {
                log::error!("Could not create the window: {e}");
                event_loop.exit();
                return;
            }
        };
        let size = window.inner_size();
        let safe_w = size.width.max(1) as f32;
        let safe_h = size.height.max(1) as f32;
        self.ui.set_board_theme(self.config.board);
        self.ui.layout(safe_w, safe_h);
        // A missing driver or an empty capability list makes the renderer
        // fail with an actionable message; there is nothing to show without
        // it, so the loop exits instead of running a black window.
        match pollster::block_on(renderer::Renderer::new(window.clone(), self.config.pieces)) {
            Ok(rend) => {
                self.window = Some(window);
                self.renderer = Some(rend);

                // Request the very first frame
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            Err(e) => {
                log::error!("Could not start the renderer: {e}");
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: NetEvent) {
        match event {
            NetEvent::FeaturedGame {
                channel,
                fen,
                white_name,
                white_rating,
                black_name,
                black_rating,
                white_secs,
                black_secs,
            } => {
                self.on_featured_game(
                    channel,
                    fen,
                    white_name,
                    white_rating,
                    black_name,
                    black_rating,
                    white_secs,
                    black_secs,
                );
            }
            NetEvent::FenUpdate {
                channel,
                fen,
                white_secs,
                black_secs,
            } => {
                let board = match position_from_fen(&channel, &fen) {
                    Some(board) => board,
                    None => {
                        log::warn!("Dropping unparseable TV fen: {}", fen);
                        return;
                    }
                };
                let side = board.turn();
                // Variant games can end without a standard checkmate/stalemate
                // (exploded king, king in the centre, lost horde, check count).
                let terminal = board.outcome().is_known()
                    || board.is_variant_end()
                    || board.halfmoves() >= 100;
                // Derive the played move from the previously displayed board
                // before overwriting it.
                self.note_live_move(&board);
                self.live_board = Some(board);
                if let Some(info) = &mut self.live_info {
                    info.white_clock = white_secs as f64;
                    info.black_clock = black_secs as f64;
                    info.side_to_move = side;
                    info.last_update = Instant::now();
                    if terminal || white_secs == 0 || black_secs == 0 {
                        info.game_over = true;
                    }
                }
            }
            NetEvent::OnlineAccount { username } => {
                self.my_username = Some(username);
            }
            NetEvent::OnlineChallengeCreated { challenge_id } => {
                self.on_online_challenge_created(challenge_id);
            }
            NetEvent::OnlineFull(full) => self.on_online_full(*full),
            NetEvent::OnlineState(state) => self.on_online_state(state),
            NetEvent::OnlineFailed { message } => self.on_online_failed(message),
            NetEvent::OnlineMoveRejected { message } => self.on_online_move_rejected(message),
            NetEvent::OnlineNotice { message } => {
                // Worker messages are already redacted; re-apply locally so a
                // future caller cannot leak the token into the notice line.
                let message = match &self.token {
                    Some(token) => lichess::redact(&message, token.as_str()),
                    None => message,
                };
                log::info!("Online notice: {message}");
                self.online_notice = Some(message);
            }
            NetEvent::ConfigChanged => {
                let Some(path) = self.config_path.clone() else {
                    return;
                };
                // Editors sometimes save through a temp file and reset the
                // mode, so re-check on every reload and never auto-fix it.
                permissions::warn_if_shared_readable(&path, "config file");
                match config::Config::load(&path) {
                    Ok(Some(config)) => {
                        self.apply_config(config);
                        if let Some(window) = self.window.as_ref() {
                            window.request_redraw();
                        }
                    }
                    // A deleted file means "back to the defaults" is equally
                    // defensible, but keeping the running theme is the least
                    // surprising thing to do while the user is editing.
                    Ok(None) => {
                        log::warn!("{} disappeared; keeping the current theme", path.display());
                    }
                    Err(e) => log::warn!("Config reload ignored: {e}"),
                }
            }
        }

        // A network event updated the board or clocks, so we need a new frame
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
    }

    /// Runs after every dispatched event. Here we keep the event-driven rule:
    /// when nothing needs a redraw we wait for the next real event, and the
    /// only timer we ever arm is the once-per-second clock tick while
    /// spectating a running game.
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(deadline) = self.next_clock_tick() {
            // The tick boundary has already passed: draw the clocks now, then
            // re-arm the timer for the following second.
            if Instant::now() >= deadline {
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let mut needs_redraw = false;

        match event {
            WindowEvent::CloseRequested => {
                self.renderer = None;
                self.window = None;
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(rend) = self.renderer.as_mut() {
                    rend.resize(size);
                    self.ui
                        .layout(size.width.max(1) as f32, size.height.max(1) as f32);
                }
                needs_redraw = true;
            }
            WindowEvent::CursorMoved { position, .. } => {
                // Dragging needs a redraw on every move (the piece follows the
                // cursor); promotion hover is the other cursor-driven visual.
                let dragging = self.handle_cursor_moved(position.x as f32, position.y as f32);
                needs_redraw = dragging
                    || self.ui.promotion_open()
                    || self.ui.challenge_open()
                    || !self.ui.controls().is_empty();
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let (x, y) = self.cursor_pos;
                self.handle_mouse_press(x as f32, y as f32);
                needs_redraw = true;
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                let (x, y) = self.cursor_pos;
                needs_redraw = self.handle_mouse_release(x as f32, y as f32);
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        physical_key: PhysicalKey::Code(code),
                        state: ElementState::Pressed,
                        text,
                        ..
                    },
                ..
            } => {
                // While the challenge panel is open every key belongs to the
                // opponent field (or submits/cancels); global shortcuts such
                // as `L`/`P`/`C` must not fire mid-edit.
                if self.ui.challenge_open() {
                    needs_redraw = self.handle_challenge_key(code, text.as_deref());
                } else {
                    match code {
                        KeyCode::KeyL => {
                            self.mode = Mode::Live;
                            self.ui.clear_selection();
                            self.ui.clear_promotion();
                            self.ui.set_checked_king(None);
                            self.ui.set_last_move(None);
                            self.history.clear();
                            self.clear_explosion();
                            self.online_notice = None;
                            needs_redraw = true;
                        }
                        KeyCode::KeyP => {
                            self.mode = Mode::Local;
                            self.ui.clear_selection();
                            self.refresh_check_highlight();
                            self.ui.set_last_move(None);
                            self.history.clear();
                            self.clear_explosion();
                            self.online_notice = None;
                            needs_redraw = true;
                        }
                        KeyCode::KeyC => {
                            self.open_challenge_panel();
                            needs_redraw = true;
                        }
                        KeyCode::Escape => {
                            self.ui.close_promotion();
                            needs_redraw = true;
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                // Age the Atomic blast first: it also refreshes the square
                // flash before the quads below are built.
                let explosion_age = self.tick_explosion();
                // Derive the pocket rows before anything reads them for layout.
                self.sync_pockets();
                // The action row only exists while an active online game runs.
                self.sync_controls();
                let texts = self.build_texts();
                let cursor = Some((self.cursor_pos.0 as f32, self.cursor_pos.1 as f32));
                let mut quads: Vec<renderer::Quad> = self
                    .ui
                    .squares
                    .iter()
                    .map(|r| renderer::Quad {
                        x: r.x,
                        y: r.y,
                        w: r.w,
                        h: r.h,
                        color: r.color,
                    })
                    .collect();

                for r in self.ui.promotion_quads(cursor) {
                    quads.push(renderer::Quad {
                        x: r.x,
                        y: r.y,
                        w: r.w,
                        h: r.h,
                        color: r.color,
                    });
                }
                // Action buttons and the modal challenge panel draw after the
                // piece pass, so they cover the board instead of being hidden.
                let mut overlay_quads: Vec<renderer::Quad> = self
                    .ui
                    .control_quads(cursor)
                    .into_iter()
                    .map(|r| renderer::Quad {
                        x: r.x,
                        y: r.y,
                        w: r.w,
                        h: r.h,
                        color: r.color,
                    })
                    .collect();
                for r in self.ui.challenge_quads(cursor) {
                    overlay_quads.push(renderer::Quad {
                        x: r.x,
                        y: r.y,
                        w: r.w,
                        h: r.h,
                        color: r.color,
                    });
                }
                // Selection tint behind the chosen pocket piece; quads draw
                // under the piece pass, so it reads as a highlight.
                for r in self.ui.pocket_quads() {
                    quads.push(renderer::Quad {
                        x: r.x,
                        y: r.y,
                        w: r.w,
                        h: r.h,
                        color: r.color,
                    });
                }
                let mut pieces: Vec<renderer::PieceElement> = self
                    .ui
                    .promotion_choices()
                    .iter()
                    .map(|c| renderer::PieceElement {
                        role: c.role,
                        color: c.color,
                        x: c.rect.x + c.rect.w * 0.5,
                        y: c.rect.y + c.rect.h * 0.5,
                        size: c.rect.h,
                        alpha: 1.0,
                    })
                    .collect();
                // Crazyhouse pocket icons (empty outside Crazyhouse); extra
                // pieces, no new pipeline.
                self.push_pocket_icons(&mut pieces);
                // Captured trays live in the player bars (Live/Play only); they
                // are ordinary extra pieces, no new pipeline.
                if let Some(rend) = self.renderer.as_ref() {
                    self.push_captured_icons(rend, &mut pieces);
                }
                // Removed Atomic pieces fade out over the already-updated
                // board; ghosts are ordinary extra pieces (the capture ghost
                // sits over the capturing piece for its 200 ms fade).
                let (ox, oy) = self.ui.board_offset();
                let sq = self.ui.square_size();
                if let (Some(age), Some(explosion)) = (explosion_age, self.explosion.as_ref()) {
                    for ghost in &explosion.ghosts {
                        let (x, y) = piece_center((ox, oy), sq, ghost.square);
                        pieces.push(renderer::PieceElement {
                            role: ghost.role,
                            color: ghost.color,
                            x,
                            y,
                            size: sq,
                            alpha: explosion_piece_alpha(age, ghost.captured),
                        });
                    }
                }
                let banner: Option<String> = match self.mode {
                    Mode::Local => App::game_banner(&self.board),
                    Mode::Live => {
                        // TV games end either through the standard outcomes,
                        // the window's 50-move counter, or a variant ending;
                        // show the banner text once the worker freezes them.
                        if self.live_info.as_ref().is_some_and(|info| info.game_over) {
                            self.live_board.as_ref().and_then(App::game_banner)
                        } else {
                            None
                        }
                    }
                    Mode::Play => match &self.online {
                        OnlineState::Failed { message, .. } => Some(message.clone()),
                        OnlineState::Challenging => {
                            Some("Validating token and creating the challenge...".to_string())
                        }
                        OnlineState::Seeking => {
                            Some("Searching for a random opponent...".to_string())
                        }
                        OnlineState::WaitingAccept { .. } => {
                            Some("Challenge sent - waiting for opponent to accept".to_string())
                        }
                        OnlineState::Finished(game) => {
                            let text = match game.winner {
                                Some(color) if color == game.my_color => "You win!",
                                Some(_) => "You lose",
                                None => "Drawn game",
                            };
                            Some(text.to_string())
                        }
                        _ => None,
                    },
                };
                let banner: Option<&str> = banner.as_deref();

                let board = match self.mode {
                    Mode::Live => self.live_board.as_ref().unwrap_or(&self.board),
                    Mode::Local => &self.board,
                    Mode::Play => match &self.online {
                        OnlineState::Active(game)
                        | OnlineState::Finished(game)
                        | OnlineState::Failed {
                            game: Some(game), ..
                        } => &game.board,
                        _ => &self.board,
                    },
                };

                // Once a press turns into a real drag, lift the piece off its
                // source and let it follow the cursor. A plain click keeps the
                // board untouched (the piece is only hidden from the moment
                // the pointer leaves the click slop). Pocket drags have no
                // board square to hide, but share the lifted piece path.
                let dragged = if self.ui.is_dragging() && self.ui.drag_moved() {
                    let cursor = (self.cursor_pos.0 as f32, self.cursor_pos.1 as f32);
                    let size = self.ui.square_size();
                    if let Some(role) = self.ui.dragging_pocket_piece() {
                        // Only the side to move has a usable pocket, so the
                        // dragged piece takes that side's colour.
                        Some((
                            renderer::DragSource::Pocket,
                            renderer::PieceElement {
                                role,
                                color: board.turn(),
                                x: cursor.0,
                                y: cursor.1,
                                size,
                                alpha: 1.0,
                            },
                        ))
                    } else {
                        self.ui.dragging_piece(board).map(|(from, role, color)| {
                            (
                                renderer::DragSource::Board(from),
                                renderer::PieceElement {
                                    role,
                                    color,
                                    x: cursor.0,
                                    y: cursor.1,
                                    size,
                                    alpha: 1.0,
                                },
                            )
                        })
                    }
                } else {
                    None
                };

                if let Some(rend) = self.renderer.as_mut() {
                    let scene = renderer::Scene {
                        quads: &quads,
                        overlay_quads: &overlay_quads,
                        board,
                        board_offset: self.ui.board_offset(),
                        square_size: self.ui.square_size(),
                        banner,
                        texts: &texts,
                        pieces: &pieces,
                        dragged,
                    };
                    // A stale surface is reconfigured inside the renderer and
                    // asks for exactly one more pass; anything further waits
                    // for the next real event, so redraws stay event-driven.
                    if rend.render(&scene) {
                        if let Some(window) = self.window.as_ref() {
                            window.request_redraw();
                        }
                    }
                }
                // Keep animating only while the blast is alive; once it
                // expires the loop drops back to Wait with no timer.
                needs_redraw = explosion_age.is_some();
            }
            _ => {}
        }

        // ONLY request a redraw if visual state actually changed
        if needs_redraw {
            if let Some(window) = self.window.as_ref() {
                window.request_redraw();
            }
        }
    }
}

fn main() {
    env_logger::init();
    let event_loop = EventLoop::<NetEvent>::with_user_event().build().unwrap();
    let proxy = event_loop.create_proxy();

    // Theme config: the directory is created owner-only (0700), and a missing
    // config is written 0600 from the documented defaults. Both are watched for
    // hot-reload; malformed files fall back to the defaults.
    let config_path = config::config_path();
    let token_path = config::token_path();
    let config = match config_path.as_deref() {
        Some(path) => {
            if let Some(dir) = path.parent() {
                if let Err(e) = permissions::create_private_dir(dir) {
                    log::warn!("Could not create {}: {e}", dir.display());
                }
            }
            match config::ensure_config_file(path) {
                Ok(true) => log::info!("Created default config at {}", path.display()),
                Ok(false) => {}
                Err(e) => log::warn!("{e}"),
            }
            // Never chmod a file the user already had: warn instead.
            permissions::warn_if_shared_readable(path, "config file");
            match config::Config::load(path) {
                Ok(Some(config)) => {
                    log::info!("Theme loaded from {}", path.display());
                    config
                }
                Ok(None) => {
                    log::info!("No {}; using the default theme", path.display());
                    config::Config::default()
                }
                Err(e) => {
                    log::warn!("{e}; using the default theme");
                    config::Config::default()
                }
            }
        }
        None => config::Config::default(),
    };
    if let Some(path) = token_path.as_deref() {
        permissions::warn_if_shared_readable(path, "API token");
    }

    let app_proxy = proxy.clone();
    let watch_proxy = proxy.clone();
    std::thread::spawn(move || lichess_worker(proxy));
    // Blocking watcher thread (same pattern as the TV worker): no polling.
    if let Some(dir) = config_path.as_deref().and_then(|path| path.parent()) {
        let dir = dir.to_path_buf();
        std::thread::spawn(move || config_watcher(watch_proxy, dir));
    }

    let mut app = App {
        proxy: Some(app_proxy),
        renderer: None,
        window: None,
        ui: ui::UI::new(),
        board: VariantPosition::default(),
        live_board: None,
        live_info: None,
        side: Color::White,
        mode: Mode::Live,
        cursor_pos: (0.0, 0.0),
        token: None,
        api: lichess::ApiClient::new(),
        my_username: None,
        online: OnlineState::Idle,
        challenge_opponent: String::new(),
        challenge_error: None,
        online_notice: None,
        history: Vec::new(),
        explosion: None,
        config,
        config_path,
    };
    event_loop.run_app(&mut app).unwrap();
}

#[cfg(test)]
mod tests_boards;
#[cfg(test)]
mod tests_common;
#[cfg(test)]
mod tests_explosions;
#[cfg(test)]
mod tests_live;
#[cfg(test)]
mod tests_local;
#[cfg(test)]
mod tests_online;
#[cfg(test)]
mod tests_render;
