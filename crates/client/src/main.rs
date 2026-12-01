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

mod config;
mod permissions;

#[derive(Debug, Clone)]
pub enum NetEvent {
    FeaturedGame {
        /// Lichess TV channel key (e.g. "atomic"); names the game's variant.
        channel: String,
        fen: String,
        white_name: String,
        white_rating: u32,
        black_name: String,
        black_rating: u32,
        white_secs: u32,
        black_secs: u32,
    },
    FenUpdate {
        channel: String,
        fen: String,
        white_secs: u32,
        black_secs: u32,
    },
    /// Token validated; carries the account name.
    OnlineAccount {
        username: String,
    },
    /// The challenge exists; the opponent still has to accept it.
    OnlineChallengeCreated {
        challenge_id: String,
    },
    /// A Board API game (accepted challenge) is set up.
    OnlineFull(Box<lichess::GameFull>),
    /// Incremental Board API state update.
    OnlineState(lichess::GameState),
    OnlineFailed {
        message: String,
    },
    /// A played move could not be sent or was not accepted; roll the optimistic
    /// board back to the last server position.
    OnlineMoveRejected {
        message: String,
    },
    /// A non-fatal action result (takeback/draw offer sent, or a safe error).
    OnlineNotice {
        message: String,
    },
    /// `config.toml` changed on disk (watcher thread); reload and repaint.
    ConfigChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Local,
    Live,
    /// Online play through the Board API (challenge a friend and play).
    Play,
}

/// An online game in progress.
struct OnlineGame {
    game_id: String,
    /// Initial position as sent by `gameFull` (`"startpos"` or a FEN); the
    /// authoritative board is always rebuilt from this plus the whole move
    /// list, so a missed frame cannot leave a stale position behind.
    initial_fen: String,
    /// What the player sees: the server board plus, while a move is in flight,
    /// the optimistic local move.
    board: VariantPosition,
    /// The last position the server confirmed.
    server_board: VariantPosition,
    /// UCI tokens from the last stream frame.
    server_moves: Vec<String>,
    /// Our move that has not been confirmed yet.
    pending: Option<PendingMove>,
    my_color: Color,
    white_name: String,
    black_name: String,
    white_rating: u32,
    black_rating: u32,
    white_clock: f64,
    black_clock: f64,
    last_update: Instant,
    game_over: bool,
    winner: Option<Color>,
}

/// A move applied optimistically: its UCI spelling and the move-list index it
/// must occupy once the server echoes it.
struct PendingMove {
    uci: String,
    index: usize,
}

enum OnlineState {
    /// No online flow running.
    Idle,
    /// The token is being validated and the challenge created.
    Challenging,
    /// A public seek is open; waiting for Lichess to pair us with a random
    /// opponent.
    Seeking,
    /// The challenge exists; waiting for the opponent to accept it.
    WaitingAccept { challenge_id: String },
    /// A running Board API game. Only this state accepts local moves.
    Active(Box<OnlineGame>),
    /// The game ended (resign, mate, clock, draw); the final board stays up.
    Finished(Box<OnlineGame>),
    /// The flow or stream failed. A game, when present, stays visible but is
    /// no longer playable.
    Failed {
        message: String,
        game: Option<Box<OnlineGame>>,
    },
}

impl OnlineState {
    /// The game to display, in any state that has one.
    fn game(&self) -> Option<&OnlineGame> {
        match self {
            OnlineState::Active(game)
            | OnlineState::Finished(game)
            | OnlineState::Failed {
                game: Some(game), ..
            } => Some(game),
            _ => None,
        }
    }

    /// The game local moves may be applied to.
    fn active_mut(&mut self) -> Option<&mut OnlineGame> {
        match self {
            OnlineState::Active(game) => Some(game),
            _ => None,
        }
    }

    fn is_startable(&self) -> bool {
        matches!(
            self,
            OnlineState::Idle | OnlineState::Finished(_) | OnlineState::Failed { .. }
        )
    }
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

/// Map a Lichess TV channel key to its shakmaty variant. `Variant::from_ascii`
/// already accepts the Lichess spellings (`kingOfTheHill`, `threeCheck`,
/// `chess960`, …); unknown keys degrade to standard chess.
fn channel_variant(channel: &str) -> Variant {
    Variant::from_ascii(channel.as_bytes()).unwrap_or(Variant::Chess)
}

/// Castling rights in Lichess variant FENs use standard notation; only the
/// Chess960 channel allows rooks anywhere on the backrank.
fn channel_castling_mode(channel: &str) -> CastlingMode {
    match channel_variant(channel) {
        Variant::Chess if channel == "chess960" => CastlingMode::Chess960,
        _ => CastlingMode::Standard,
    }
}

/// Parse a TV FEN into the variant position its channel plays: a concrete
/// `FromSetup` constructor per variant, wrapped in `VariantPosition` for
/// rendering. Variant-only moves (Crazyhouse drops etc.) stay spectate-only.
fn position_from_fen(channel: &str, fen: &str) -> Option<VariantPosition> {
    let setup = Fen::from_ascii(fen.as_bytes()).ok()?.into_setup();
    let mode = channel_castling_mode(channel);
    let pos: VariantPosition = match channel_variant(channel) {
        Variant::Atomic => Atomic::from_setup(setup, mode).ok()?.into(),
        Variant::Antichess => Antichess::from_setup(setup, mode).ok()?.into(),
        Variant::KingOfTheHill => KingOfTheHill::from_setup(setup, mode).ok()?.into(),
        Variant::ThreeCheck => ThreeCheck::from_setup(setup, mode).ok()?.into(),
        Variant::Crazyhouse => Crazyhouse::from_setup(setup, mode).ok()?.into(),
        Variant::RacingKings => RacingKings::from_setup(setup, mode).ok()?.into(),
        Variant::Horde => Horde::from_setup(setup, mode).ok()?.into(),
        Variant::Chess => Chess::from_setup(setup, mode).ok()?.into(),
    };
    Some(pos)
}

/// `Move::to()` reports the rook square for castling; clicks and highlights
/// work on the king's destination square. Variant-only move kinds
/// (Crazyhouse drops, etc.) have no origin square, so the
/// `mv.from() == Some(..)` filters at the click sites already exclude them —
/// variant play stays spectate-only.
fn move_destination(mv: Move, pos: &VariantPosition) -> Square {
    match mv {
        Move::Castle { .. } => mv
            .castling_side()
            .map(|side| side.king_to(pos.turn()))
            .unwrap_or_else(|| mv.to()),
        _ => mv.to(),
    }
}

fn color_name(color: Color) -> &'static str {
    match color {
        Color::White => "White",
        Color::Black => "Black",
    }
}

/// `3+2` style label for a `(limit, increment)` time control in seconds.
fn clock_label((limit, increment): (u32, u32)) -> String {
    match (limit % 60, limit / 60) {
        (0, minutes) => format!("{minutes}+{increment}"),
        _ => format!("{limit}s+{increment}"),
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

fn format_clock(secs: f64) -> String {
    let secs = secs.max(0.0) as u64;
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

/// Material values in pawn units; the king is never captured in normal play.
fn role_value(role: Role) -> i32 {
    match role {
        Role::Pawn => 1,
        Role::Knight | Role::Bishop => 3,
        Role::Rook => 5,
        Role::Queen => 9,
        Role::King => 0,
    }
}

/// The reference position for the captured-material count-diff: the variant's
/// own starting position (Horde starts with its pawn wall, Racing Kings without
/// pawns, and so on).
fn variant_start(variant: Variant) -> VariantPosition {
    match variant {
        Variant::Chess => Chess::default().into(),
        Variant::Atomic => Atomic::default().into(),
        Variant::Antichess => Antichess::default().into(),
        Variant::Crazyhouse => Crazyhouse::default().into(),
        Variant::Horde => Horde::default().into(),
        Variant::KingOfTheHill => KingOfTheHill::default().into(),
        Variant::ThreeCheck => ThreeCheck::default().into(),
        Variant::RacingKings => RacingKings::default().into(),
    }
}

fn piece_count(pos: &VariantPosition, color: Color, role: Role) -> u32 {
    Square::ALL
        .iter()
        .filter(|&&sq| {
            pos.board()
                .piece_at(sq)
                .is_some_and(|p| p.color == color && p.role == role)
        })
        .count() as u32
}

/// Captured material, derived statelessly by counting what is missing from the
/// variant's starting position. Because nothing is accumulated, a reconnect or
/// a channel rotation can never leave stale pieces in the tray.
///
/// Approximation: promotions upset the counts (a promoted white pawn reads as a
/// captured white pawn *and* a captured black pawn), so trays can be off by one
/// pawn unit per promotion. Spectate mode sees no moves history to correct it;
/// online games are close because promotions are rare (see AGENTS.md).
struct Captures {
    /// Black pieces White captured, in tray order.
    by_white: Vec<Role>,
    /// White pieces Black captured, in tray order.
    by_black: Vec<Role>,
    /// Material lead in pawn units; positive means White is ahead.
    advantage: i32,
}

impl Captures {
    fn of(pos: &VariantPosition) -> Self {
        let start = variant_start(pos.variant());
        let mut by_white = Vec::new();
        let mut by_black = Vec::new();
        let mut white_points = 0;
        let mut black_points = 0;

        // Pawns first, then ascending value, like a Lichess tray.
        for role in [
            Role::Pawn,
            Role::Knight,
            Role::Bishop,
            Role::Rook,
            Role::Queen,
        ] {
            let value = role_value(role);
            let black_missing = piece_count(&start, Color::Black, role)
                .saturating_sub(piece_count(pos, Color::Black, role));
            let white_missing = piece_count(&start, Color::White, role)
                .saturating_sub(piece_count(pos, Color::White, role));
            for _ in 0..black_missing {
                by_white.push(role);
                white_points += value;
            }
            for _ in 0..white_missing {
                by_black.push(role);
                black_points += value;
            }
        }

        Self {
            by_white,
            by_black,
            advantage: white_points - black_points,
        }
    }
}

/// The move that took `prev` to `next`, if exactly one legal move explains the
/// new piece placement. Used for TV, where only FENs arrive: a missed move (or
/// a new game) makes every candidate fail the comparison, so nothing is
/// highlighted rather than something wrong.
fn derive_played_move(prev: &VariantPosition, next: &VariantPosition) -> Option<Move> {
    for mv in prev.legal_moves() {
        let mut probe = prev.clone();
        probe.play_unchecked(mv);
        if probe.board() == next.board() {
            return Some(mv);
        }
    }
    None
}

/// The (origin, destination) tint of the last echoed move, re-derived from
/// the server position it produced. Used to restore the last-move highlight
/// after an accepted takeback rewound the move list.
fn last_move_of(initial_fen: &str, moves: &[String]) -> Option<(Square, Square)> {
    let last = moves.last()?;
    let prev = game_position(initial_fen, &moves[..moves.len() - 1]);
    let Ok(uci) = UciMove::from_ascii(last.as_bytes()) else {
        return None;
    };
    let Ok(mv) = uci.to_move(&prev) else {
        return None;
    };
    mv.from().map(|from| (from, move_destination(mv, &prev)))
}

#[cfg(test)]
fn derive_last_move(prev: &VariantPosition, next: &VariantPosition) -> Option<(Square, Square)> {
    let mv = derive_played_move(prev, next)?;
    // Variant-only moves (Crazyhouse drops) have no origin square.
    Some((mv.from()?, move_destination(mv, prev)))
}

/// Atomic blast flash lifetime, in milliseconds.
const EXPLOSION_MS: f32 = 500.0;
/// Captured pieces disappear faster than the rest of the blast.
const CAPTURED_FADE_MS: f32 = 200.0;
/// Peak flash alpha over the base square colour (the UI blends it in).
const EXPLOSION_ALPHA: f32 = 0.8;

/// One piece the blast removed, snapshotted from the pre-move position so it
/// can fade out over the after-move board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExplosionGhost {
    role: Role,
    color: Color,
    square: Square,
    /// The piece captured on the destination square (fades in 200 ms).
    captured: bool,
}

/// A transient Atomic explosion. The board already holds the result; this is
/// purely the visual: the flashed radius, the removed pieces, and when the
/// effect started.
struct Explosion {
    squares: Vec<Square>,
    ghosts: Vec<ExplosionGhost>,
    start: Instant,
}

/// Blast radius in Atomic: the capture square plus its Moore neighbourhood,
/// clipped to the board. shakmaty removes the same neighbourhood (minus
/// explosion-immune pawns); this list is only for the flash.
fn explosion_squares(center: Square) -> Vec<Square> {
    let file = center.file().to_u32() as i32;
    let rank = center.rank().to_u32() as i32;
    let mut squares = Vec::with_capacity(9);
    for df in -1..=1 {
        for dr in -1..=1 {
            let f = file + df;
            let r = rank + dr;
            if (0..8).contains(&f) && (0..8).contains(&r) {
                squares.push(Square::new((r * 8 + f) as u32));
            }
        }
    }
    squares.sort_by_key(|sq| *sq as u8);
    squares
}

/// The square whose piece was captured: the destination, except for en
/// passant where the pawn stands beside it.
fn captured_square(mv: Move) -> Option<Square> {
    match mv {
        Move::Normal {
            capture: Some(_),
            to,
            ..
        } => Some(to),
        Move::EnPassant { from, to } => Some(Square::from_coords(to.file(), from.rank())),
        _ => None,
    }
}

/// Build the visual blast for `mv` when it is a capture in an Atomic position.
/// `prev` is the position before the move and `next` after it. Ghosts are only
/// pieces shakmaty actually removed, so explosion-immune pawns stay solid.
fn explosion_for(prev: &VariantPosition, next: &VariantPosition, mv: Move) -> Option<Explosion> {
    if prev.variant() != Variant::Atomic {
        return None;
    }
    let captured = captured_square(mv)?;
    let squares = explosion_squares(mv.to());
    let ghosts = squares
        .iter()
        .filter(|sq| Some(**sq) != mv.from())
        .filter_map(|&sq| {
            let before = prev.board().piece_at(sq)?;
            // The mover left its origin; pawns are immune; anything else that
            // changed on these squares was destroyed by the blast.
            if next.board().piece_at(sq) == Some(before) {
                return None;
            }
            Some(ExplosionGhost {
                role: before.role,
                color: before.color,
                square: sq,
                captured: sq == captured,
            })
        })
        .collect();
    Some(Explosion {
        squares,
        ghosts,
        start: Instant::now(),
    })
}

/// Flash strength at `elapsed_ms`: bright at the start, easing to zero across
/// the 500 ms window.
fn explosion_flash(elapsed_ms: f32) -> f32 {
    let t = (elapsed_ms / EXPLOSION_MS).clamp(0.0, 1.0);
    EXPLOSION_ALPHA * (1.0 - t * t)
}

/// Ghost alpha: linear 1 → 0 over the blast window; the captured piece uses a
/// shorter 200 ms window so the capture reads immediately.
fn explosion_piece_alpha(elapsed_ms: f32, captured: bool) -> f32 {
    let window = if captured {
        CAPTURED_FADE_MS
    } else {
        EXPLOSION_MS
    };
    (1.0 - elapsed_ms / window).clamp(0.0, 1.0)
}

/// Screen centre of a board square for the extra-piece pass.
fn piece_center(offset: (f32, f32), sq: f32, square: Square) -> (f32, f32) {
    (
        offset.0 + (square.file().to_u32() as f32 + 0.5) * sq,
        offset.1 + (7.0 - square.rank().to_u32() as f32 + 0.5) * sq,
    )
}

/// How many captured-piece icons fit in the row from `start` to `end`.
/// Truncates instead of colliding with the clock.
fn tray_fit(start: f32, end: f32, count: usize, icon: f32, gap: f32) -> usize {
    let mut fit = 0;
    let mut x = start;
    while fit < count && x + icon <= end {
        fit += 1;
        x += icon + gap;
    }
    fit
}

/// Grouped Crazyhouse pocket contents in tray order (pawns first), straight
/// from shakmaty's authoritative pockets. Every other variant has no pockets,
/// so the pocket UI simply stays empty there.
fn pocket_items(pos: &VariantPosition, color: Color) -> Vec<(Role, u8)> {
    let Some(pockets) = pos.pockets() else {
        return Vec::new();
    };
    let by_role = pockets.get(color);
    [
        Role::Pawn,
        Role::Knight,
        Role::Bishop,
        Role::Rook,
        Role::Queen,
    ]
    .into_iter()
    .filter_map(|role| {
        let count = *by_role.get(role);
        (count > 0).then_some((role, count))
    })
    .collect()
}

/// Empty squares where `role` may be dropped, taken from shakmaty's legal
/// move list. Drop legality is never decided by the UI.
fn drop_squares(pos: &VariantPosition, role: Role) -> Vec<Square> {
    pos.legal_moves()
        .into_iter()
        .filter_map(|mv| match mv {
            Move::Put { role: dropped, to } if dropped == role => Some(to),
            _ => None,
        })
        .collect()
}

/// The legal drop of `role` onto `to`, if one exists.
fn find_drop(pos: &VariantPosition, role: Role, to: Square) -> Option<Move> {
    pos.legal_moves().into_iter().find(|&mv| {
        matches!(
            mv,
            Move::Put { role: dropped, to: square } if dropped == role && square == to
        )
    })
}

/// Clock text with the material lead appended for the leading side.
fn clock_with_advantage(secs: f64, advantage: i32) -> String {
    if advantage > 0 {
        format!("{} +{}", format_clock(secs), advantage)
    } else {
        format_clock(secs)
    }
}

/// One player bar above/below the board (Live and Play modes).
struct PlayerBar {
    label: String,
    /// Clock text, carrying "+N" for the side that leads on material.
    clock: String,
    /// Opponent-coloured pieces this player captured, in tray order.
    captured: Vec<Role>,
    /// Text baseline.
    y: f32,
}

/// Coordinates are tinted with the opposite colour of the square they sit on,
/// so they always contrast — the same trick Lichess and Chess.com use. The
/// tints follow the active [`ui::BoardTheme`], so every palette stays legible.
fn coord_color(theme: ui::BoardTheme, file: u8, rank: u8) -> [f32; 4] {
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
    /// Open the Stage 2 challenge panel instead of starting the flow
    /// immediately. The token file is created (0600) here so the user has a
    /// place to paste it; a missing token is shown inside the panel, not as a
    /// failed game, because the panel is still open for correction.
    fn open_challenge_panel(&mut self) {
        if !self.online.is_startable() {
            return;
        }
        // The auth flow owns the token file: create an empty owner-only file if
        // it is missing, so the user has a 0600 place to paste the token.
        // Existing files are never rewritten or chmod'ed, only checked. Unit
        // tests have no event loop (`proxy` is `None`) and never touch the
        // user's config directory.
        if self.proxy.is_some() {
            if let Some(path) = config::token_path() {
                match permissions::ensure_private_empty_file(&path) {
                    Ok(true) => log::info!("Created {} for the API token", path.display()),
                    Ok(false) => {}
                    Err(e) => log::warn!("Could not create {}: {e}", path.display()),
                }
                permissions::warn_if_shared_readable(&path, "API token");
            }
        }
        self.mode = Mode::Play;
        self.ui.clear_selection();
        self.ui.clear_promotion();
        self.ui.set_last_move(None);
        self.history.clear();
        self.clear_explosion();
        self.online_notice = None;
        self.challenge_error = if lichess::read_token().is_some() {
            None
        } else {
            Some("No API token - set it in ~/.config/lichess-rs/token".to_string())
        };
        if self.challenge_opponent.is_empty() {
            if let Some(name) = read_opponent() {
                self.challenge_opponent = name;
            }
        }
        self.ui.open_challenge();
    }

    /// Colour selected in the challenge panel.
    fn panel_color(&self) -> lichess::ChallengeColor {
        match self.ui.challenge_color_index() {
            0 => lichess::ChallengeColor::White,
            1 => lichess::ChallengeColor::Black,
            _ => lichess::ChallengeColor::Random,
        }
    }

    /// Build a validated challenge from the panel's current selections. Split
    /// from submission so the validation is testable without a worker.
    fn panel_challenge_request(&self) -> Result<lichess::ChallengeRequest, String> {
        let opponent = self.challenge_opponent.trim();
        lichess::validate_username(opponent).map_err(|e| e.to_string())?;
        let (limit, increment) = self.ui.challenge_clock();
        lichess::ChallengeRequest::new(opponent, false, limit, increment, self.panel_color())
            .map_err(|e| e.to_string())
    }

    /// Build a validated random-seek request from the panel's clock/colour.
    /// Random games are **rated** and always use a **random colour**: only
    /// rated standard random-colour seeks enter Lichess's matchmaking pools.
    /// A casual or colour-forced seek is just a lobby hook that waits for
    /// someone to accept it manually, which is why the colour picker does not
    /// apply here.
    fn panel_seek_request(&self) -> Result<lichess::SeekRequest, String> {
        let (limit, increment) = self.ui.challenge_clock();
        lichess::SeekRequest::new(true, limit, increment, lichess::ChallengeColor::Random)
            .map_err(|e| e.to_string())
    }

    /// The token for an online flow; seeds `self.token` and reports a missing
    /// token inside the still-open challenge panel.
    fn online_token(&mut self) -> Option<lichess::Token> {
        match self.token.clone().or_else(lichess::read_token) {
            Some(token) => {
                self.token = Some(token.clone());
                Some(token)
            }
            None => {
                self.challenge_error =
                    Some("No API token - set it in ~/.config/lichess-rs/token".to_string());
                None
            }
        }
    }

    /// Start random matchmaking. The opponent field is left empty; the seek
    /// uses the selected rapid clock and colour.
    fn start_random_seek(&mut self) {
        let request = match self.panel_seek_request() {
            Ok(request) => request,
            Err(message) => {
                self.challenge_error = Some(message);
                return;
            }
        };
        let Some(token) = self.online_token() else {
            return;
        };
        self.challenge_error = None;
        self.online_notice = None;
        self.ui.close_challenge();
        self.ui.clear_selection();
        self.ui.clear_promotion();
        self.ui.set_last_move(None);
        self.history.clear();
        self.clear_explosion();
        self.online = OnlineState::Seeking;
        let Some(proxy) = self.proxy.clone() else {
            return;
        };
        let api = self.api.clone();
        std::thread::spawn(move || online_seek_worker(proxy, api, token, request));
    }

    /// Validate the panel, read the token, close the panel and hand the
    /// long-running work (challenge keep-alive + game stream) to a worker.
    /// An empty opponent field starts random matchmaking instead.
    /// The state machine is `Idle → Challenging`/`Seeking`, then the worker
    /// reports `WaitingAccept` / `Active` / `Failed`.
    fn submit_challenge(&mut self) {
        if !self.online.is_startable() {
            return;
        }
        if self.challenge_opponent.trim().is_empty() {
            self.start_random_seek();
            return;
        }
        let request = match self.panel_challenge_request() {
            Ok(request) => request,
            Err(message) => {
                self.challenge_error = Some(message);
                return;
            }
        };
        let Some(token) = self.online_token() else {
            return;
        };
        self.challenge_error = None;
        self.online_notice = None;
        self.ui.close_challenge();
        self.ui.clear_selection();
        self.online = OnlineState::Challenging;
        let Some(proxy) = self.proxy.clone() else {
            return;
        };
        let api = self.api.clone();
        std::thread::spawn(move || online_worker(proxy, api, token, request));
    }

    /// Keyboard input while the challenge panel is open. Only the opponent
    /// field edits text; Enter submits, Escape closes. Returns whether the
    /// frame needs repainting.
    fn handle_challenge_key(&mut self, code: KeyCode, text: Option<&str>) -> bool {
        match code {
            KeyCode::Escape => {
                self.ui.close_challenge();
                true
            }
            KeyCode::Enter | KeyCode::NumpadEnter => {
                self.submit_challenge();
                true
            }
            KeyCode::Backspace => {
                self.challenge_opponent.pop();
                true
            }
            _ => {
                let Some(text) = text else {
                    return false;
                };
                let mut changed = false;
                for c in text.chars() {
                    if self.challenge_opponent.chars().count() >= 30 {
                        break;
                    }
                    if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                        self.challenge_opponent.push(c);
                        changed = true;
                    }
                }
                changed
            }
        }
    }

    /// Mouse input while the challenge panel is open. A click outside the
    /// panel (or Cancel) closes it; the typed opponent is kept for next time.
    fn handle_challenge_click(&mut self, x: f32, y: f32) {
        match self.ui.challenge_hit(x, y) {
            Some(ui::ChallengeHit::Clock(index)) => self.ui.select_challenge_clock(index),
            Some(ui::ChallengeHit::Color(index)) => self.ui.select_challenge_color(index),
            Some(ui::ChallengeHit::Create) => self.submit_challenge(),
            Some(ui::ChallengeHit::Cancel) | None => self.ui.close_challenge(),
            Some(ui::ChallengeHit::Opponent) | Some(ui::ChallengeHit::Inside) => {}
        }
    }

    /// `OnlineChallengeCreated`: the challenge exists, so only the opponent's
    /// acceptance is missing. Ignored unless we were still validating; a late
    /// event must not pull an active game back to `WaitingAccept`.
    fn on_online_challenge_created(&mut self, challenge_id: String) {
        if matches!(self.online, OnlineState::Challenging) {
            log::info!("Challenge {challenge_id} sent; waiting for acceptance");
            self.online = OnlineState::WaitingAccept { challenge_id };
        }
    }

    /// `gameFull`: set up the running game and enter `Active` (or `Finished`
    /// when the first frame already carries a terminal status).
    fn on_online_full(&mut self, full: lichess::GameFull) {
        let Some(me) = self.my_username.clone() else {
            self.on_online_failed("Online account was not loaded".to_string());
            return;
        };
        let my_color = if full.white.name.eq_ignore_ascii_case(&me) {
            Color::White
        } else {
            Color::Black
        };
        let initial_fen = full.initial_fen.unwrap_or_else(|| "startpos".to_string());
        let server_moves = split_moves(&full.state.moves);
        let server_board = game_position(&initial_fen, &server_moves);
        // A fresh online game starts without a last-move highlight or notices.
        // A background start (the user switched to Local while waiting) must
        // not wipe the Local view's tint and history, so gate the visual reset
        // on the Play view being the one on screen.
        if self.mode == Mode::Play {
            self.ui.set_last_move(None);
            self.history.clear();
        }
        self.online_notice = None;
        self.challenge_error = None;
        let game_over = full.state.status != "started";
        let game = Box::new(OnlineGame {
            game_id: full.id,
            initial_fen,
            board: server_board.clone(),
            server_board,
            server_moves,
            pending: None,
            my_color,
            white_name: full.white.name,
            black_name: full.black.name,
            white_rating: full.white.rating.unwrap_or(0),
            black_rating: full.black.rating.unwrap_or(0),
            white_clock: full.state.wtime as f64 / 1000.0,
            black_clock: full.state.btime as f64 / 1000.0,
            last_update: Instant::now(),
            game_over,
            winner: winner_color(full.state.winner.as_deref()),
        });
        self.online = if game_over {
            OnlineState::Finished(game)
        } else {
            OnlineState::Active(game)
        };
    }

    /// `gameState`: reconcile the optimistic board with the authoritative move
    /// list. Our move is confirmed when the server echoes the same UCI token
    /// at the index it was played; if the server skipped it (a rejection) the
    /// board rolls back to the last server position. Unconfirmed states keep
    /// the optimistic board on screen, so play never waits for a round trip.
    fn on_online_state(&mut self, state: lichess::GameState) {
        let game_over = state.status != "started";
        let winner = winner_color(state.winner.as_deref());
        let new_moves = split_moves(&state.moves);
        let mut tail_history = Vec::new();
        let mut tail_last = None;
        let mut tail_explosion = None;
        let mut rollback_optimistic = false;
        let mut rejected = false;
        let mut accepted = false;

        if let OnlineState::Active(game) = &mut self.online {
            let previous_len = game.server_moves.len();
            let mut tail_start = previous_len.min(new_moves.len());
            if let Some(pending) = game.pending.take() {
                if new_moves.get(pending.index) == Some(&pending.uci) {
                    // Confirmed: the optimistic SAN is already in history.
                    accepted = true;
                    tail_start = (pending.index + 1).min(new_moves.len());
                } else if new_moves.len() <= pending.index {
                    // The stream has not caught up yet: keep showing the move.
                    game.pending = Some(pending);
                    tail_start = new_moves.len();
                } else {
                    // The server moved past our index with a different move.
                    rejected = true;
                    rollback_optimistic = true;
                    tail_start = pending.index.min(new_moves.len());
                }
            }

            // An accepted takeback shrinks the echoed list; rewind the
            // display state with it, but only when none of our own pending
            // move is riding along (nothing to roll back then, the optimistic
            // SAN stays on screen).
            let rewind = game.pending.is_none() && new_moves.len() < previous_len;
            // Replay only the unseen tail on the old authoritative board, so
            // every new ply contributes exactly one SAN entry and the final
            // one drives the last-move highlight and Atomic blast. On
            // confirmation the optimistic board already contains our move,
            // so the tail starts after it.
            let mut cursor = if accepted {
                game.board.clone()
            } else {
                game.server_board.clone()
            };
            for uci in &new_moves[tail_start..] {
                let Ok(parsed) = UciMove::from_ascii(uci.as_bytes()) else {
                    log::warn!("UCI replay stopped at {uci}");
                    break;
                };
                let Ok(mv) = parsed.to_move(&cursor) else {
                    log::warn!("UCI replay stopped at {uci}");
                    break;
                };
                tail_history.push(San::from_move(&cursor, mv).to_string());
                let prev = cursor.clone();
                cursor.play_unchecked(mv);
                tail_last = mv.from().map(|from| (from, move_destination(mv, &prev)));
                tail_explosion = explosion_for(&prev, &cursor, mv);
            }

            game.server_moves = new_moves;
            game.server_board = game_position(&game.initial_fen, &game.server_moves);
            // An unconfirmed pending move keeps `board` optimistic; otherwise
            // the authoritative position wins (including the rollback case).
            if game.pending.is_none() {
                game.board = game.server_board.clone();
            }
            // A confirmed takeback rewound the echoed list: rewind the
            // history to the shorter count and re-derive the tint from the
            // position the server kept, so model and view agree again.
            if self.mode == Mode::Play && rewind {
                self.history.truncate(game.server_moves.len());
                self.ui
                    .set_last_move(last_move_of(&game.initial_fen, &game.server_moves));
            }
            game.white_clock = state.wtime as f64 / 1000.0;
            game.black_clock = state.btime as f64 / 1000.0;
            game.last_update = Instant::now();
            game.game_over = game_over;
            game.winner = winner;
        }

        // The reconciled tail belongs to this online game: its SAN, last-move
        // tint and blast belong to the Play view only, so a background stream
        // never annotates the Local board or the TV screen either.
        if self.mode == Mode::Play {
            if rollback_optimistic {
                self.history.pop();
            }
            self.history.extend(tail_history);
            if let Some(last) = tail_last {
                self.ui.set_last_move(Some(last));
                self.explosion = tail_explosion;
            }
        }
        if rejected {
            self.online_notice = Some("Move rejected - board restored".to_string());
            log::warn!("Online move was not echoed by the server; rolled back");
        }
        if game_over {
            // The stream declares the end: nothing may still be played, so
            // the terminal frame must not leave a promotion menu behind that
            // could fire a move into a finished game.
            self.ui.close_promotion();
            self.ui.clear_selection();
            let previous = std::mem::replace(&mut self.online, OnlineState::Idle);
            if let OnlineState::Active(game) = previous {
                self.online = OnlineState::Finished(game);
            } else {
                self.online = previous;
            }
        }
    }

    /// The HTTP layer could not deliver a move (or Lichess refused it). Roll
    /// the optimistic board back immediately; if the stream later turns out to
    /// have accepted the move anyway, normal reconciliation re-advances and
    /// re-adds the SAN exactly once.
    fn on_online_move_rejected(&mut self, message: String) {
        let message = match &self.token {
            Some(token) => lichess::redact(&message, token.as_str()),
            None => message,
        };
        let mut rolled_back = false;
        if let OnlineState::Active(game) = &mut self.online {
            if game.pending.take().is_some() {
                game.board = game.server_board.clone();
                rolled_back = true;
            }
        }
        // The rollback undoes Play-view state only; another mode's tint
        // and history are not ours to pop or clear.
        if rolled_back && self.mode == Mode::Play {
            self.history.pop();
            // The highlight referred to the optimistic move; nothing on the
            // restored board produced it.
            self.ui.set_last_move(None);
            self.explosion = None;
        }
        log::warn!("{message}");
        self.online_notice = Some(message);
    }

    /// Any worker error lands here. The last board stays visible when one
    /// exists, but the state is no longer playable.
    fn on_online_failed(&mut self, message: String) {
        let previous = std::mem::replace(&mut self.online, OnlineState::Idle);
        if let OnlineState::WaitingAccept { challenge_id } = &previous {
            log::warn!("Challenge {challenge_id} did not start: {message}");
        }
        let game = match previous {
            OnlineState::Active(game) | OnlineState::Finished(game) => Some(game),
            OnlineState::Failed { game, .. } => game,
            _ => None,
        };
        // Belt and braces: no code path may echo the token into the banner.
        let message = match &self.token {
            Some(token) => lichess::redact(&message, token.as_str()),
            None => message,
        };
        log::warn!("Online play failed: {message}");
        self.online_notice = None;
        self.online = OnlineState::Failed { message, game };
    }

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

    fn build_texts(&self) -> Vec<renderer::TextElement> {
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
    fn challenge_texts(&self) -> Vec<renderer::TextElement> {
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
    fn push_control_texts(&self, out: &mut Vec<renderer::TextElement>) {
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
    fn player_bars(&self) -> Option<[PlayerBar; 2]> {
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

    fn push_player_bars(&self, texts: &mut Vec<renderer::TextElement>) {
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
    fn push_captured_icons(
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
    fn push_pocket_icons(&self, out: &mut Vec<renderer::PieceElement>) {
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
    fn push_pocket_badges(&self, texts: &mut Vec<renderer::TextElement>) {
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
    fn sync_pockets(&mut self) {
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
    fn history_panel(&self) -> Option<(f32, f32)> {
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
    fn push_move_history(&self, texts: &mut Vec<renderer::TextElement>) {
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
    fn next_clock_tick(&self) -> Option<Instant> {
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
    fn push_coordinates(&self, texts: &mut Vec<renderer::TextElement>) {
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

    /// Which board clicks operate on: the local one in local play, the
    /// online one while a Board API game is running.
    fn active_board(&mut self) -> Option<&mut VariantPosition> {
        match self.mode {
            Mode::Local => Some(&mut self.board),
            Mode::Play => self.online.active_mut().map(|game| &mut game.board),
            Mode::Live => None,
        }
    }

    /// Post a played move to Lichess in the background. The board already
    /// advanced optimistically; the stream confirms (or a failure rolls back).
    fn post_online_move(&mut self, mv: Move) {
        let game_id = self.online_game().map(|game| game.game_id.clone());
        let Some(game_id) = game_id else { return };
        let Some(token) = self.token.clone() else {
            return;
        };
        // Unit tests have no event loop and must never hit the network.
        let Some(proxy) = self.proxy.clone() else {
            return;
        };
        let api = self.api.clone();
        let uci = mv.to_uci(CastlingMode::Standard).to_string();
        std::thread::spawn(move || {
            if let Err(e) = api.play_board_move(&token, &game_id, &uci) {
                let message = online_error("Move failed", &e, &token);
                log::warn!("{message}");
                let _ = proxy.send_event(NetEvent::OnlineMoveRejected { message });
            }
        });
    }

    /// The online game to display, in any state that still has a board.
    fn online_game(&self) -> Option<&OnlineGame> {
        self.online.game()
    }

    /// Show the Takeback / Draw / Resign row only while a Board API game is
    /// running and movable; a finished or failed game keeps the final board
    /// but has nothing to send.
    fn sync_controls(&mut self) {
        let visible = self.mode == Mode::Play
            && matches!(&self.online, OnlineState::Active(game) if !game.game_over);
        self.ui.set_controls_visible(visible);
    }

    /// Send a takeback/draw offer or a resignation. The notice is optimistic
    /// ("... sent"); the game stream reports the real outcome, and a transport
    /// failure replaces the notice with a redacted message.
    fn send_control(&mut self, kind: ui::ControlKind) {
        let Some(game) = self.online_game() else {
            return;
        };
        if !matches!(self.online, OnlineState::Active(_)) {
            return;
        }
        let game_id = game.game_id.clone();
        let Some(token) = self.token.clone() else {
            self.online_notice = Some("No API token - cannot send that".to_string());
            return;
        };
        let api = self.api.clone();
        self.online_notice = Some(
            match kind {
                ui::ControlKind::Takeback => "Takeback offer sent",
                ui::ControlKind::Draw => "Draw offer sent",
                ui::ControlKind::Resign => "Resigning...",
            }
            .to_string(),
        );
        // Unit tests have no event loop; the optimistic notice above is the
        // observable part there, and no request leaves the process.
        let Some(proxy) = self.proxy.clone() else {
            return;
        };
        std::thread::spawn(move || {
            let result = match kind {
                ui::ControlKind::Takeback => api.takeback(&token, &game_id),
                ui::ControlKind::Draw => api.offer_draw(&token, &game_id),
                ui::ControlKind::Resign => api.resign(&token, &game_id),
            };
            if let Err(e) = result {
                let message = online_error("Online control failed", &e, &token);
                log::warn!("{message}");
                let _ = proxy.send_event(NetEvent::OnlineNotice { message });
            }
        });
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

/// TV channels the worker rotates through. The variant channels make sure
/// every shakmaty variant lights up during a cycle; each stream is held
/// open for `TV_CHANNEL_DWELL` and then rotated.
const TV_CHANNELS: &[&str] = &[
    "best",
    "atomic",
    "horde",
    "crazyhouse",
    "kingOfTheHill",
    "threeCheck",
    "antichess",
    "racingKings",
    "chess960",
];

/// How long one TV channel is watched before rotating to the next.
const TV_CHANNEL_DWELL: Duration = Duration::from_secs(30);

fn lichess_worker(proxy: EventLoopProxy<NetEvent>) {
    let mut channel_idx = 0usize;
    loop {
        let channel = TV_CHANNELS[channel_idx % TV_CHANNELS.len()];
        channel_idx += 1;
        let started = Instant::now();
        log::info!("Connecting to Lichess TV stream (channel {})...", channel);
        let result =
            lichess::stream_tv_feed(Some(channel), TV_CHANNEL_DWELL, |event| match event {
                lichess::TvStreamEvent::Featured(data) => {
                    let mut white_name = String::new();
                    let mut black_name = String::new();
                    let (mut white_rating, mut black_rating) = (0, 0);
                    let (mut white_secs, mut black_secs) = (0, 0);
                    for p in &data.players {
                        if p.color == "white" {
                            white_name = p.user.name.clone();
                            white_rating = p.rating;
                            white_secs = p.seconds;
                        } else {
                            black_name = p.user.name.clone();
                            black_rating = p.rating;
                            black_secs = p.seconds;
                        }
                    }
                    let _ = proxy.send_event(NetEvent::FeaturedGame {
                        channel: channel.to_string(),
                        fen: data.fen,
                        white_name,
                        white_rating,
                        black_name,
                        black_rating,
                        white_secs,
                        black_secs,
                    });
                }
                lichess::TvStreamEvent::Fen(data) => {
                    let _ = proxy.send_event(NetEvent::FenUpdate {
                        channel: channel.to_string(),
                        fen: data.fen,
                        white_secs: data.wc,
                        black_secs: data.bc,
                    });
                }
            });

        match result {
            Ok(()) => log::info!("TV stream (channel {}) rotated", channel),
            Err(e) => log::warn!("TV stream (channel {}) ended: {}", channel, e),
        }

        // Don't hot-loop when a channel is refused or closes at once.
        if started.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

/// Blocking config watcher: `notify` delivers filesystem events on its own
/// thread; this thread forwards them to the event loop. No polling, no async
/// runtime, and nothing runs again until the next event — idle CPU stays at 0.
fn config_watcher(proxy: EventLoopProxy<NetEvent>, dir: PathBuf) {
    use notify::{RecursiveMode, Watcher};

    let (tx, rx) = std::sync::mpsc::channel();
    // Watch the directory, not the file: editors save by writing a temp file
    // and renaming it over `config.toml`, which would drop a file watch.
    let mut watcher =
        match notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
            if let Ok(event) = result {
                let touches_config = event
                    .paths
                    .iter()
                    .any(|path| path.file_name().is_some_and(|name| name == "config.toml"));
                // Some backends report a directory rename without a path.
                if touches_config || event.paths.is_empty() {
                    let _ = tx.send(());
                }
            }
        }) {
            Ok(watcher) => watcher,
            Err(e) => {
                log::warn!("Config hot-reload unavailable: {e}");
                return;
            }
        };
    if let Err(e) = watcher.watch(&dir, RecursiveMode::NonRecursive) {
        log::warn!("Could not watch {}: {e}", dir.display());
        return;
    }
    log::info!("Watching {} for theme changes", dir.display());

    // One save can emit several events; coalesce the burst into one reload.
    while rx.recv().is_ok() {
        while rx.recv_timeout(Duration::from_millis(120)).is_ok() {}
        let _ = proxy.send_event(NetEvent::ConfigChanged);
    }
    drop(watcher);
}

/// Opponent name: the `LICHESS_OPPONENT` environment variable first, then
/// the first line of `~/.config/lichess-rs/opponent`.
fn read_opponent() -> Option<String> {
    if let Ok(name) = std::env::var("LICHESS_OPPONENT") {
        let name = name.trim().to_string();
        if !name.is_empty() {
            return Some(name);
        }
    }
    let file = config::config_dir()?.join("opponent");
    std::fs::read_to_string(file)
        .ok()
        .and_then(|contents| contents.lines().next().map(|line| line.trim().to_string()))
        .filter(|line| !line.is_empty())
}

/// Replay a full UCI move list (as the Board API stream sends it) onto a
/// board, using the board's own side-to-move tracking.
#[cfg(test)]
fn replay_uci(board: &mut VariantPosition, moves: &str) {
    replay_tokens(board, &split_moves(moves));
}

/// Apply UCI tokens in order, stopping at the first unparsable or illegal one.
fn replay_tokens(board: &mut VariantPosition, moves: &[String]) {
    for uci in moves {
        let Ok(parsed) = UciMove::from_ascii(uci.as_bytes()) else {
            log::warn!("UCI replay stopped at {uci}");
            break;
        };
        match parsed.to_move(board) {
            Ok(mv) => board.play_unchecked(mv),
            Err(_) => {
                log::warn!("UCI replay stopped at {uci}");
                break;
            }
        }
    }
}

/// Split a Board API move list into UCI tokens.
fn split_moves(moves: &str) -> Vec<String> {
    moves.split_whitespace().map(str::to_string).collect()
}

/// Rebuild the authoritative position from the initial FEN and the *whole*
/// move list. Rebuilding beats incrementally patching the board: a duplicated
/// or missed frame can never leave the server board in a state the server did
/// not send.
fn game_position(initial_fen: &str, moves: &[String]) -> VariantPosition {
    let mut board = match initial_fen {
        "startpos" => VariantPosition::default(),
        fen => position_from_fen("standard", fen).unwrap_or_default(),
    };
    replay_tokens(&mut board, moves);
    board
}

/// Turn an upstream Board API error into a short, user-readable message. The
/// full (redacted) detail still goes to the log, so debugging keeps the status
/// and transport context without dumping it into the banner.
fn online_error(context: &str, error: &lichess::Error, token: &lichess::Token) -> String {
    let detail = lichess::redact(&format!("{context}: {error}"), token.as_str());
    log::warn!("{detail}");

    match error {
        lichess::Error::InvalidInput { field, message } => format!("Invalid {field}: {message}"),
        lichess::Error::RateLimited { retry_after } => match retry_after {
            Some(delay) => format!("Lichess rate limit - retry in {} s", delay.as_secs().max(1)),
            None => "Lichess rate limit - retry shortly".to_string(),
        },
        lichess::Error::Parse(_) | lichess::Error::Protocol(_) => {
            "Lichess sent an unexpected response".to_string()
        }
        lichess::Error::Io(_) => "Network error - could not reach Lichess".to_string(),
        lichess::Error::Http(_) => "Network error - could not reach Lichess".to_string(),
        lichess::Error::HttpStatus { .. } => {
            let status = error.http_status();
            let base = match status {
                Some(401) => {
                    "Lichess rejected the token - check ~/.config/lichess-rs/token".to_string()
                }
                Some(403) => {
                    "Token needs the board:play scope - create a new one on Lichess".to_string()
                }
                Some(404) => format!("{context} - not found on Lichess"),
                Some(429) => "Lichess rate limit - retry shortly".to_string(),
                Some(400) => "Lichess rejected the request".to_string(),
                Some(status) if status >= 500 => {
                    "Lichess is having trouble - try again".to_string()
                }
                Some(status) => format!("Lichess returned HTTP {status}"),
                None => "Network error - could not reach Lichess".to_string(),
            };
            // On a 400 the server body carries the precise reason; append it
            // so a rejected seek says *why* (e.g. "Invalid time control").
            match (status, error.server_message()) {
                (Some(400), Some(reason)) => {
                    format!("{base}: {}", lichess::redact(&reason, token.as_str()))
                }
                _ => base,
            }
        }
    }
}

/// Board API winner strings are `white` / `black`.
fn winner_color(winner: Option<&str>) -> Option<Color> {
    match winner {
        Some(name) if name.eq_ignore_ascii_case("white") => Some(Color::White),
        Some(name) if name.eq_ignore_ascii_case("black") => Some(Color::Black),
        _ => None,
    }
}

/// Long-running online play worker: validate the token, create the
/// challenge, wait for acceptance, then stream the game to the event loop
/// until it ends. Every failure is a safe, token-free message.
fn online_worker(
    proxy: EventLoopProxy<NetEvent>,
    api: lichess::ApiClient,
    token: lichess::Token,
    request: lichess::ChallengeRequest,
) {
    let me = match api.account_me(&token) {
        Ok(me) => me,
        Err(e) => {
            let _ = proxy.send_event(NetEvent::OnlineFailed {
                message: online_error("Token check failed", &e, &token),
            });
            return;
        }
    };
    let _ = proxy.send_event(NetEvent::OnlineAccount {
        username: me.username,
    });

    let opponent = request.username().to_string();
    let mut challenge_id = None;
    let outcome = api.create_challenge(&token, &request, |created| {
        challenge_id = Some(created.id.clone());
        log::info!(
            "Challenge {} sent to {}; keeping it alive until answered",
            created.id,
            opponent
        );
        let _ = proxy.send_event(NetEvent::OnlineChallengeCreated {
            challenge_id: created.id.clone(),
        });
    });
    match outcome {
        Ok(lichess::ChallengeOutcome::Accepted) => {}
        Ok(lichess::ChallengeOutcome::Declined) => {
            let _ = proxy.send_event(NetEvent::OnlineFailed {
                message: format!("{opponent} declined the challenge"),
            });
            return;
        }
        Ok(lichess::ChallengeOutcome::Canceled) => {
            let _ = proxy.send_event(NetEvent::OnlineFailed {
                message: format!("Challenge to {opponent} was canceled or expired"),
            });
            return;
        }
        Err(e) => {
            let _ = proxy.send_event(NetEvent::OnlineFailed {
                message: online_error(&format!("Could not challenge {opponent}"), &e, &token),
            });
            return;
        }
    }

    // The invitation was accepted; the game stream can still 404 for a moment
    // while the game is created, then it stays open until the game ends.
    let Some(challenge_id) = challenge_id else {
        let _ = proxy.send_event(NetEvent::OnlineFailed {
            message: "The challenge was accepted without an id".to_string(),
        });
        return;
    };
    stream_started_game(&proxy, &api, &token, &challenge_id);
}

/// Long-running random-matchmaking worker: validate the token, snapshot the
/// current games, hold a public seek open until Lichess pairs us, then adopt
/// the new game and stream it like a challenge game.
fn online_seek_worker(
    proxy: EventLoopProxy<NetEvent>,
    api: lichess::ApiClient,
    token: lichess::Token,
    request: lichess::SeekRequest,
) {
    let me = match api.account_me(&token) {
        Ok(me) => me,
        Err(e) => {
            let _ = proxy.send_event(NetEvent::OnlineFailed {
                message: online_error("Token check failed", &e, &token),
            });
            return;
        }
    };
    let _ = proxy.send_event(NetEvent::OnlineAccount {
        username: me.username,
    });

    // Remember what was already running so the game created by this seek can
    // be told apart from an unrelated one.
    let before = match api.ongoing_game_ids(&token) {
        Ok(ids) => ids,
        Err(e) => {
            let _ = proxy.send_event(NetEvent::OnlineFailed {
                message: online_error("Could not check your games", &e, &token),
            });
            return;
        }
    };

    log::info!(
        "Seeking a random {} game: {}s + {}s, colour {}",
        if request.rated() { "rated" } else { "casual" },
        request.clock_limit(),
        request.clock_increment(),
        request.color().as_str()
    );
    if let Err(e) = api.seek_random(&token, &request) {
        let _ = proxy.send_event(NetEvent::OnlineFailed {
            message: online_error("Could not start a random game", &e, &token),
        });
        return;
    }

    // The seek stream closes on acceptance or expiry. A newly accepted game
    // can take a moment to appear in the ongoing-games list.
    for attempt in 0..20 {
        match api.ongoing_game_ids(&token) {
            Ok(ids) => {
                if let Some(game_id) = ids.iter().find(|id| !before.contains(id)) {
                    log::info!("Seek paired us into game {game_id}");
                    stream_started_game(&proxy, &api, &token, game_id);
                    return;
                }
            }
            Err(e) => {
                let _ = proxy.send_event(NetEvent::OnlineFailed {
                    message: online_error("Could not check your games", &e, &token),
                });
                return;
            }
        }
        if attempt < 19 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    let _ = proxy.send_event(NetEvent::OnlineFailed {
        message: "No opponent found - try again".to_string(),
    });
    log::info!("Seek stream closed without a new game in /api/account/playing");
}

/// Stream a game that has just been created (challenge or seek). The board
/// stream 404s briefly while Lichess finishes creating it.
fn stream_started_game(
    proxy: &EventLoopProxy<NetEvent>,
    api: &lichess::ApiClient,
    token: &lichess::Token,
    game_id: &str,
) {
    for _ in 0..20 {
        match api.stream_board_game(token, game_id, |event| forward_board_event(proxy, event)) {
            Ok(()) => return,
            Err(e) if e.is_not_found() => {
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(e) => {
                let _ = proxy.send_event(NetEvent::OnlineFailed {
                    message: online_error("Game stream failed", &e, token),
                });
                return;
            }
        }
    }
    let _ = proxy.send_event(NetEvent::OnlineFailed {
        message: "The game did not start - try again".to_string(),
    });
}

/// Map Board API stream events onto the app's event enum.
fn forward_board_event(proxy: &EventLoopProxy<NetEvent>, event: lichess::BoardStreamEvent) {
    let send = match event {
        lichess::BoardStreamEvent::Full(full) => Some(NetEvent::OnlineFull(full)),
        lichess::BoardStreamEvent::State(state) => Some(NetEvent::OnlineState(state)),
        // Chat and opponent-gone notices are out of scope for now.
        lichess::BoardStreamEvent::Chat(_) | lichess::BoardStreamEvent::OpponentGone(_) => None,
    };
    if let Some(event) = send {
        let _ = proxy.send_event(event);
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
