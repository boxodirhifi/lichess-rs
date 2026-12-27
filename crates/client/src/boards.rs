use super::*;

/// Map a Lichess TV channel key to its shakmaty variant. `Variant::from_ascii`
/// already accepts the Lichess spellings (`kingOfTheHill`, `threeCheck`,
/// `chess960`, …); unknown keys degrade to standard chess.
pub(super) fn channel_variant(channel: &str) -> Variant {
    Variant::from_ascii(channel.as_bytes()).unwrap_or(Variant::Chess)
}

/// Castling rights in Lichess variant FENs use standard notation; only the
/// Chess960 channel allows rooks anywhere on the backrank.
pub(super) fn channel_castling_mode(channel: &str) -> CastlingMode {
    match channel_variant(channel) {
        Variant::Chess if channel == "chess960" => CastlingMode::Chess960,
        _ => CastlingMode::Standard,
    }
}

/// Parse a TV FEN into the variant position its channel plays: a concrete
/// `FromSetup` constructor per variant, wrapped in `VariantPosition` for
/// rendering. Variant-only moves (Crazyhouse drops etc.) stay spectate-only.
pub(super) fn position_from_fen(channel: &str, fen: &str) -> Option<VariantPosition> {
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
pub(super) fn move_destination(mv: Move, pos: &VariantPosition) -> Square {
    match mv {
        Move::Castle { .. } => mv
            .castling_side()
            .map(|side| side.king_to(pos.turn()))
            .unwrap_or_else(|| mv.to()),
        _ => mv.to(),
    }
}

/// Material values in pawn units; the king is never captured in normal play.
pub(super) fn role_value(role: Role) -> i32 {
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
pub(super) fn variant_start(variant: Variant) -> VariantPosition {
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

pub(super) fn piece_count(pos: &VariantPosition, color: Color, role: Role) -> u32 {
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
pub(super) struct Captures {
    /// Black pieces White captured, in tray order.
    pub(super) by_white: Vec<Role>,
    /// White pieces Black captured, in tray order.
    pub(super) by_black: Vec<Role>,
    /// Material lead in pawn units; positive means White is ahead.
    pub(super) advantage: i32,
}

impl Captures {
    pub(super) fn of(pos: &VariantPosition) -> Self {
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
pub(super) fn derive_played_move(prev: &VariantPosition, next: &VariantPosition) -> Option<Move> {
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
pub(super) fn last_move_of(initial_fen: &str, moves: &[String]) -> Option<(Square, Square)> {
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
pub(super) fn derive_last_move(
    prev: &VariantPosition,
    next: &VariantPosition,
) -> Option<(Square, Square)> {
    let mv = derive_played_move(prev, next)?;
    // Variant-only moves (Crazyhouse drops) have no origin square.
    Some((mv.from()?, move_destination(mv, prev)))
}

/// Atomic blast flash lifetime, in milliseconds.
pub(super) const EXPLOSION_MS: f32 = 500.0;
/// Captured pieces disappear faster than the rest of the blast.
pub(super) const CAPTURED_FADE_MS: f32 = 200.0;
/// Peak flash alpha over the base square colour (the UI blends it in).
pub(super) const EXPLOSION_ALPHA: f32 = 0.8;

/// One piece the blast removed, snapshotted from the pre-move position so it
/// can fade out over the after-move board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ExplosionGhost {
    pub(super) role: Role,
    pub(super) color: Color,
    pub(super) square: Square,
    /// The piece captured on the destination square (fades in 200 ms).
    pub(super) captured: bool,
}

/// A transient Atomic explosion. The board already holds the result; this is
/// purely the visual: the flashed radius, the removed pieces, and when the
/// effect started.
pub(super) struct Explosion {
    pub(super) squares: Vec<Square>,
    pub(super) ghosts: Vec<ExplosionGhost>,
    pub(super) start: Instant,
}

/// Blast radius in Atomic: the capture square plus its Moore neighbourhood,
/// clipped to the board. shakmaty removes the same neighbourhood (minus
/// explosion-immune pawns); this list is only for the flash.
pub(super) fn explosion_squares(center: Square) -> Vec<Square> {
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
pub(super) fn captured_square(mv: Move) -> Option<Square> {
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
pub(super) fn explosion_for(
    prev: &VariantPosition,
    next: &VariantPosition,
    mv: Move,
) -> Option<Explosion> {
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
pub(super) fn explosion_flash(elapsed_ms: f32) -> f32 {
    let t = (elapsed_ms / EXPLOSION_MS).clamp(0.0, 1.0);
    EXPLOSION_ALPHA * (1.0 - t * t)
}

/// Ghost alpha: linear 1 → 0 over the blast window; the captured piece uses a
/// shorter 200 ms window so the capture reads immediately.
pub(super) fn explosion_piece_alpha(elapsed_ms: f32, captured: bool) -> f32 {
    let window = if captured {
        CAPTURED_FADE_MS
    } else {
        EXPLOSION_MS
    };
    (1.0 - elapsed_ms / window).clamp(0.0, 1.0)
}

/// Grouped Crazyhouse pocket contents in tray order (pawns first), straight
/// from shakmaty's authoritative pockets. Every other variant has no pockets,
/// so the pocket UI simply stays empty there.
pub(super) fn pocket_items(pos: &VariantPosition, color: Color) -> Vec<(Role, u8)> {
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
pub(super) fn drop_squares(pos: &VariantPosition, role: Role) -> Vec<Square> {
    pos.legal_moves()
        .into_iter()
        .filter_map(|mv| match mv {
            Move::Put { role: dropped, to } if dropped == role => Some(to),
            _ => None,
        })
        .collect()
}

/// The legal drop of `role` onto `to`, if one exists.
pub(super) fn find_drop(pos: &VariantPosition, role: Role, to: Square) -> Option<Move> {
    pos.legal_moves().into_iter().find(|&mv| {
        matches!(
            mv,
            Move::Put { role: dropped, to: square } if dropped == role && square == to
        )
    })
}

/// Replay a full UCI move list (as the Board API stream sends it) onto a
/// board, using the board's own side-to-move tracking.
#[cfg(test)]
pub(super) fn replay_uci(board: &mut VariantPosition, moves: &str) {
    replay_tokens(board, &split_moves(moves));
}

/// Apply UCI tokens in order, stopping at the first unparsable or illegal one.
pub(super) fn replay_tokens(board: &mut VariantPosition, moves: &[String]) {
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
pub(super) fn split_moves(moves: &str) -> Vec<String> {
    moves.split_whitespace().map(str::to_string).collect()
}

/// Rebuild the authoritative position from the initial FEN and the *whole*
/// move list. Rebuilding beats incrementally patching the board: a duplicated
/// or missed frame can never leave the server board in a state the server did
/// not send.
pub(super) fn game_position(initial_fen: &str, moves: &[String]) -> VariantPosition {
    let mut board = match initial_fen {
        "startpos" => VariantPosition::default(),
        fen => position_from_fen("standard", fen).unwrap_or_default(),
    };
    replay_tokens(&mut board, moves);
    board
}

/// Replay a full move list from the initial position, collecting SAN per ply.
/// Stop at the first unparsable or illegal token (like `replay_tokens`).
///
/// Each returned string is a SAN representation of the ply, as produced by
/// `shakmaty::san::San::from_move`. If a move cannot be parsed or applied,
/// replay stops and the SAN list up to that point is returned.
///
/// The `initial_fen` is a full FEN string (e.g. `"startpos"` or a variant FEN).
/// Moves are given as UCI strings (e.g. `"e2e4"`).
#[allow(dead_code)]
pub(super) fn san_replay(initial_fen: &str, moves: &[String]) -> Vec<String> {
    // Starting position from the FEN using the variant's setup constructor,
    // then wrap in VariantPosition so we can use the board() method etc.
    let start_pos = game_position(initial_fen, &[]);
    // Use VariantPosition as the replay board (it implements shakmaty::Position).
    let mut pos = start_pos;
    let san_list: Vec<String> = moves
        .iter()
        .filter_map(|m| {
            if let Ok(uci) = shakmaty::uci::UciMove::from_ascii(m.as_bytes()) {
                if let Ok(mv) = uci.to_move(&pos) {
                    let san = shakmaty::san::San::from_move(&pos, mv);
                    pos.play_unchecked(mv);
                    Some(san.to_string())
                } else {
                    // Illegal move – stop replay.
                    None
                }
            } else {
                // Unparsable token – stop replay.
                None
            }
        })
        .collect();
    san_list
}

/// Board API winner strings are `white` / `black`.
pub(super) fn winner_color(winner: Option<&str>) -> Option<Color> {
    match winner {
        Some(name) if name.eq_ignore_ascii_case("white") => Some(Color::White),
        Some(name) if name.eq_ignore_ascii_case("black") => Some(Color::Black),
        _ => None,
    }
}
