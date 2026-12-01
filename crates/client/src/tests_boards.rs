use super::*;

use super::tests_common::*;

#[test]
fn tv_channel_keys_pick_their_variants() {
    assert_eq!(channel_variant("atomic"), Variant::Atomic);
    assert_eq!(channel_variant("horde"), Variant::Horde);
    assert_eq!(channel_variant("crazyhouse"), Variant::Crazyhouse);
    assert_eq!(channel_variant("antichess"), Variant::Antichess);
    assert_eq!(channel_variant("kingOfTheHill"), Variant::KingOfTheHill);
    assert_eq!(channel_variant("threeCheck"), Variant::ThreeCheck);
    assert_eq!(channel_variant("racingKings"), Variant::RacingKings);
    // Chess960 is standard chess with different castling encoding.
    assert_eq!(channel_variant("chess960"), Variant::Chess);
    assert_eq!(channel_castling_mode("chess960"), CastlingMode::Chess960);
    assert_eq!(channel_castling_mode("atomic"), CastlingMode::Standard);
    // Unknown keys degrade to standard chess instead of failing.
    assert_eq!(channel_variant("mystery"), Variant::Chess);
}

#[test]
fn tv_games_build_their_variants() {
    // A real Lichess TV horde game: a pawn horde vs a small army.
    let horde = position_from_fen(
        "horde",
        "4k1nr/r7/5PP1/4P3/1P1P1PP1/1PP3PP/PPP4P/1PPP1Pq1 b k - 0 33",
    )
    .expect("horde fen");
    assert_eq!(horde.variant(), Variant::Horde);
    let (white, black) = piece_counts(&horde);
    assert_eq!(white, 19, "the horde is pawns only");
    assert_eq!(black, 5);
    let _ = horde.legal_moves();

    // A real Lichess TV atomic game.
    let atomic = position_from_fen(
        "atomic",
        "r2k1b1r/pp3Bp1/2p2p2/4p2p/3PP3/2P2P2/PP4P1/R4K2 b - - 0 15",
    )
    .expect("atomic fen");
    assert_eq!(atomic.variant(), Variant::Atomic);
    let (white, black) = piece_counts(&atomic);
    assert_eq!(white, 10);
    assert_eq!(black, 11);
    let _ = atomic.legal_moves();

    // Crazyhouse positions carry pockets, which nothing but rules use
    // (UI and rendering read the board only) — spectate-only.
    let crazy = position_from_fen(
        "crazyhouse",
        "1Q~2bq2/4b1kp/3pPp1n/6p1/4b2P/4P1R1/PPP2PP1/R2QK1NR/NNBRppp w KQ - 0 32",
    )
    .expect("crazyhouse fen");
    assert_eq!(crazy.variant(), Variant::Crazyhouse);
    assert!(crazy.pockets().is_some());
    let _ = crazy.legal_moves();
}

#[test]
fn atomic_positions_stay_out_of_standard_chess() {
    // Kings on a8/b7 are adjacent: legal in Atomic (capturing the king
    // ends the game with an explosion), illegal as standard chess.
    let adjacent = "k7/1K6/8/8/8/8/8/8 w - - 0 1";
    assert!(position_from_fen("atomic", adjacent).is_some());
    assert!(position_from_fen("standard", adjacent).is_none());
}

#[test]
fn variant_end_banner_names_the_variant() {
    // White king already stands on one of the four centre (hill) squares.
    let board = position_from_fen("kingOfTheHill", "8/8/8/3K4/8/8/8/k7 w - - 0 1")
        .expect("king of the hill fen");
    assert!(board.is_variant_end());
    let text = App::game_banner(&board).expect("variant banner");
    assert!(
        text.starts_with("King in the centre - White wins"),
        "banner: {text}"
    );
}

#[test]
fn replay_uci_applies_moves_with_side_to_move() {
    let mut board = VariantPosition::default();
    replay_uci(&mut board, "e2e4 g8f6 b1c3");
    assert_eq!(board.turn(), Color::Black);
    assert_eq!(
        board.board().piece_at(Square::C3).map(|p| p.role),
        Some(Role::Knight)
    );

    // Standard UCI castling is king-to-destination.
    let mut board = VariantPosition::default();
    replay_uci(&mut board, "e2e4 e7e5 g1f3 b8c6 f1c4 g8f6 e1g1");
    assert_eq!(
        board.board().piece_at(Square::G1).map(|p| p.role),
        Some(Role::King)
    );
    assert_eq!(board.turn(), Color::Black);

    // Unknown moves stop the replay instead of panicking.
    let mut board = VariantPosition::default();
    replay_uci(&mut board, "e2e4 nonsense e7e5");
    assert_eq!(board.turn(), Color::Black);
}

#[test]
fn crazyhouse_pockets_come_straight_from_shakmaty() {
    let fen = "4k3/8/8/8/8/8/8/4K3[QRBNPrbn] w - - 0 1";
    let board = position_from_fen("crazyhouse", fen).expect("crazyhouse fen");
    assert_eq!(
        pocket_items(&board, Color::White),
        vec![
            (Role::Pawn, 1),
            (Role::Knight, 1),
            (Role::Bishop, 1),
            (Role::Rook, 1),
            (Role::Queen, 1),
        ]
    );
    assert_eq!(
        pocket_items(&board, Color::Black),
        vec![(Role::Knight, 1), (Role::Bishop, 1), (Role::Rook, 1)]
    );

    let mut app = app_from_crazyhouse_fen(fen);
    app.sync_pockets();
    assert_eq!(app.ui.pockets(Color::White).len(), 5);
    assert_eq!(app.ui.pockets(Color::Black).len(), 3);
    // White is to move, so only White's pocket is usable.
    assert!(app.ui.pockets(Color::White).iter().all(|p| p.interactive));
    assert!(app.ui.pockets(Color::Black).iter().all(|p| !p.interactive));
}

#[test]
fn standard_chess_has_no_pocket_ui_or_drop_candidates() {
    let board = VariantPosition::default();
    assert!(pocket_items(&board, Color::White).is_empty());
    assert!(pocket_items(&board, Color::Black).is_empty());
    assert!(drop_squares(&board, Role::Knight).is_empty());

    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.sync_pockets();
    assert!(app.ui.pockets(Color::White).is_empty());
    assert!(app.ui.pockets(Color::Black).is_empty());
    // Board clicks keep working exactly as before.
    let (x, y) = square_center(&app, Square::E2);
    app.handle_board_click(x, y);
    assert_eq!(app.ui.selected_square(), Some(Square::E2));
    assert_eq!(app.ui.selected_pocket_piece(), None);
}

#[test]
fn drops_are_identified_by_role_and_destination() {
    let board = position_from_fen("crazyhouse", "4k3/8/8/8/8/8/8/4K3[Q] w - - 0 1")
        .expect("crazyhouse fen");
    let targets = drop_squares(&board, Role::Queen);
    assert!(targets.contains(&Square::D4));
    // Only empty squares: the kings' squares are never drop targets.
    assert!(!targets.contains(&Square::E1));
    assert!(!targets.contains(&Square::E8));

    let mv = find_drop(&board, Role::Queen, Square::D4).expect("legal drop");
    assert!(matches!(
        mv,
        Move::Put {
            role: Role::Queen,
            to: Square::D4
        }
    ));
    assert_eq!(mv.from(), None, "drops have no origin square");

    let mut after = board.clone();
    after.play_unchecked(mv);
    assert_eq!(
        after
            .board()
            .piece_at(Square::D4)
            .map(|p| (p.role, p.color)),
        Some((Role::Queen, Color::White))
    );
    let pockets = after.pockets().expect("crazyhouse pockets");
    assert_eq!(*pockets.get(Color::White).get(Role::Queen), 0);
}

#[test]
fn last_move_derivation_handles_every_move_kind() {
    let start = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

    // Normal push.
    let prev = position_from_fen("standard", start).expect("start fen");
    let mut next = prev.clone();
    play_uci(&mut next, "e2e4");
    assert_eq!(
        derive_last_move(&prev, &next),
        Some((Square::E2, Square::E4))
    );

    // Capture.
    let prev = position_from_fen(
        "standard",
        "rnbqkbnr/ppp1pppp/8/3p4/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 0 2",
    )
    .expect("capture fen");
    let mut next = prev.clone();
    play_uci(&mut next, "e4d5");
    assert_eq!(
        derive_last_move(&prev, &next),
        Some((Square::E4, Square::D5))
    );

    // Castling maps to the king's destination, not the rook's.
    let prev =
        position_from_fen("standard", "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1").expect("castle fen");
    let mut next = prev.clone();
    play_uci(&mut next, "e1g1");
    assert_eq!(
        derive_last_move(&prev, &next),
        Some((Square::E1, Square::G1))
    );

    // En passant.
    let prev =
        position_from_fen("standard", "4k3/8/8/3pP3/8/8/8/4K3 w - d6 0 1").expect("en passant fen");
    let mut next = prev.clone();
    play_uci(&mut next, "e5d6");
    assert_eq!(
        derive_last_move(&prev, &next),
        Some((Square::E5, Square::D6))
    );

    // Promotion.
    let prev =
        position_from_fen("standard", "8/4P3/8/8/8/8/8/4K2k w - - 0 1").expect("promotion fen");
    let mut next = prev.clone();
    play_uci(&mut next, "e7e8q");
    assert_eq!(
        derive_last_move(&prev, &next),
        Some((Square::E7, Square::E8))
    );
}

#[test]
fn captured_material_is_a_stateless_count_diff() {
    // White lost a rook on a1, Black lost a knight on g8: Black leads by 2.
    let board = position_from_fen(
        "standard",
        "rnbqkb1r/pppppppp/8/8/8/8/PPPPPPPP/1NBQKBNR w - - 0 1",
    )
    .expect("capture fen");
    let caps = Captures::of(&board);
    assert_eq!(caps.by_white, vec![Role::Knight]);
    assert_eq!(caps.by_black, vec![Role::Rook]);
    assert_eq!(caps.advantage, -2);

    // An untouched starting board has empty trays and level material.
    let start = VariantPosition::default();
    let caps = Captures::of(&start);
    assert!(caps.by_white.is_empty());
    assert!(caps.by_black.is_empty());
    assert_eq!(caps.advantage, 0);
}

#[test]
fn captured_tray_truncates_when_space_is_tight() {
    // 9 icons of 20 px, 2 px apart, fit into 200 px.
    assert_eq!(tray_fit(0.0, 200.0, 10, 20.0, 2.0), 9);
    // A tight row keeps only the first two.
    assert_eq!(tray_fit(10.0, 60.0, 10, 20.0, 2.0), 2);
    // No room at all: nothing is drawn rather than colliding with the clock.
    assert_eq!(tray_fit(100.0, 100.0, 3, 20.0, 2.0), 0);
    assert_eq!(tray_fit(150.0, 100.0, 3, 20.0, 2.0), 0);
    // Fewer pieces than the row can hold: all of them.
    assert_eq!(tray_fit(0.0, 200.0, 2, 20.0, 2.0), 2);
}
