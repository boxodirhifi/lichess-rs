use super::*;

use super::tests_common::*;

#[test]
fn atomic_explosion_radius_is_the_moore_neighbourhood() {
    // An interior capture touches nine squares.
    let e4 = explosion_squares(Square::E4);
    assert_eq!(e4.len(), 9);
    for sq in [
        Square::E4,
        Square::D3,
        Square::D4,
        Square::D5,
        Square::E3,
        Square::E5,
        Square::F3,
        Square::F4,
        Square::F5,
    ] {
        assert!(e4.contains(&sq), "missing {sq:?}");
    }

    // Edge and corner blasts clip to the board instead of wrapping.
    assert_eq!(explosion_squares(Square::A1).len(), 4);
    assert_eq!(explosion_squares(Square::H4).len(), 6);
    assert!(!explosion_squares(Square::A1).contains(&Square::H1));
}

#[test]
fn atomic_capture_reports_the_blast_and_removed_pieces() {
    // exd5 with a black knight on c6 (explodes) and a white pawn on e6
    // (pawns are immune to Atomic explosions and must stay solid).
    let prev =
        position_from_fen("atomic", "4k3/8/2n1P3/3p4/4P3/8/8/4K3 w - - 0 1").expect("atomic fen");
    let mv = find_move(&prev, Square::E4, Square::D5);
    let mut next = prev.clone();
    next.play_unchecked(mv);

    let explosion = explosion_for(&prev, &next, mv).expect("atomic capture explodes");
    assert_eq!(explosion.squares.len(), 9);
    for sq in [Square::D5, Square::C6, Square::E6, Square::C4, Square::E4] {
        assert!(explosion.squares.contains(&sq), "missing {sq:?}");
    }

    let captured = explosion
        .ghosts
        .iter()
        .find(|ghost| ghost.square == Square::D5)
        .expect("captured pawn ghost");
    assert!(
        captured.captured,
        "the piece on the destination fades faster"
    );
    assert_eq!((captured.role, captured.color), (Role::Pawn, Color::Black));

    let knight = explosion
        .ghosts
        .iter()
        .find(|ghost| ghost.square == Square::C6)
        .expect("adjacent knight ghost");
    assert!(!knight.captured);
    assert_eq!(knight.role, Role::Knight);

    // Neither the mover's origin nor the immune pawn becomes a ghost;
    // both survive shakmaty's blast.
    assert!(!explosion
        .ghosts
        .iter()
        .any(|ghost| ghost.square == Square::E4));
    assert!(!explosion
        .ghosts
        .iter()
        .any(|ghost| ghost.square == Square::E6));
    assert_eq!(
        next.board().piece_at(Square::E6).map(|p| (p.role, p.color)),
        Some((Role::Pawn, Color::White))
    );
}

#[test]
fn only_atomic_captures_explode() {
    let quiet_prev =
        position_from_fen("atomic", "4k3/8/2n5/3p4/4P3/8/8/4K3 w - - 0 1").expect("atomic fen");
    let quiet = find_move(&quiet_prev, Square::E4, Square::E5);
    let mut quiet_next = quiet_prev.clone();
    quiet_next.play_unchecked(quiet);
    assert!(explosion_for(&quiet_prev, &quiet_next, quiet).is_none());

    let standard =
        position_from_fen("standard", "r3k3/8/8/3p4/4P3/8/8/4K3 w - - 0 1").expect("standard fen");
    let capture = find_move(&standard, Square::E4, Square::D5);
    let mut next = standard.clone();
    next.play_unchecked(capture);
    assert!(
        explosion_for(&standard, &next, capture).is_none(),
        "captures outside Atomic stay quiet"
    );
}

#[test]
fn explosion_alpha_fades_over_its_window() {
    assert!((explosion_flash(0.0) - 0.8).abs() < 1e-6);
    assert!((explosion_flash(250.0) - 0.6).abs() < 1e-6);
    assert!((explosion_flash(500.0) - 0.0).abs() < 1e-6);
    assert_eq!(explosion_flash(600.0), 0.0);
    assert!(explosion_flash(100.0) < explosion_flash(50.0));
    assert!(explosion_flash(300.0) < explosion_flash(100.0));

    assert!((explosion_piece_alpha(0.0, false) - 1.0).abs() < 1e-6);
    assert!((explosion_piece_alpha(250.0, false) - 0.5).abs() < 1e-6);
    assert_eq!(explosion_piece_alpha(500.0, false), 0.0);
    assert!(explosion_piece_alpha(600.0, false) == 0.0);
    // The captured piece goes over 200 ms, so it is half gone at 100 ms.
    assert!((explosion_piece_alpha(100.0, true) - 0.5).abs() < 1e-6);
    assert_eq!(explosion_piece_alpha(200.0, true), 0.0);
}

#[test]
fn local_atomic_capture_starts_a_blast_and_a_second_one_overwrites_it() {
    // White c4/e4 pawns, Black b5/d5 pawns. Atomic captures explode both
    // the capturing and the captured piece, so exd5 empties d5 while the
    // adjacent c4 pawn survives (pawns are immune to the blast).
    let mut app = app_from_atomic_fen("4k3/8/8/1p1p4/2P1P3/8/8/4K3 w - - 0 1");
    let first = find_move(&app.board, Square::E4, Square::D5);
    app.apply_move(first);

    let first_blast = app.explosion.as_ref().expect("first blast");
    let first_squares = first_blast.squares.clone();
    assert!(first_squares.contains(&Square::D5));
    assert_eq!(
        first_blast
            .ghosts
            .iter()
            .map(|ghost| ghost.square)
            .collect::<Vec<_>>(),
        vec![Square::D5],
        "the captured pawn is the only removed piece; c4 is immune"
    );
    assert!(app.board.board().piece_at(Square::D5).is_none());
    assert_eq!(
        app.board
            .board()
            .piece_at(Square::C4)
            .map(|p| (p.role, p.color)),
        Some((Role::Pawn, Color::White)),
        "shakmaty keeps pawns out of the blast"
    );

    // Black takes back on c4: a second blast at a different centre.
    let second = find_move(&app.board, Square::B5, Square::C4);
    app.apply_move(second);

    let second_blast = app.explosion.as_ref().expect("second blast");
    assert_ne!(second_blast.squares, first_squares, "the new blast wins");
    assert!(second_blast.squares.contains(&Square::C4));
    assert!(second_blast.squares.contains(&Square::B3));
    assert!(!second_blast.squares.contains(&Square::E5));
    assert_eq!(
        second_blast
            .ghosts
            .iter()
            .map(|ghost| ghost.square)
            .collect::<Vec<_>>(),
        vec![Square::C4]
    );
    // The board is the authoritative result: both pawns at the second
    // blast are gone and no stale first-blast ghost is left behind.
    assert!(app.board.board().piece_at(Square::C4).is_none());
    assert!(app.board.board().piece_at(Square::B5).is_none());
    assert!(app.board.board().piece_at(Square::D5).is_none());
}

#[test]
fn an_explosion_expires_after_its_window() {
    let mut app = app_from_atomic_fen("4k3/8/8/3p4/4P3/8/8/4K3 w - - 0 1");
    let mv = find_move(&app.board, Square::E4, Square::D5);
    app.apply_move(mv);
    assert!(app.explosion.is_some());
    assert!(app.tick_explosion().is_some(), "a fresh blast is animating");

    // Pretend the effect started more than 500 ms ago.
    if let Some(explosion) = app.explosion.as_mut() {
        explosion.start = Instant::now() - Duration::from_millis(600);
    }
    assert_eq!(app.tick_explosion(), None);
    assert!(app.explosion.is_none(), "the expired blast is dropped");
}

#[test]
fn live_atomic_capture_derives_the_blast() {
    let prev =
        position_from_fen("atomic", "4k3/8/8/3p4/4P3/8/8/4K3 w - - 0 1").expect("atomic fen");
    let mv = find_move(&prev, Square::E4, Square::D5);
    let mut next = prev.clone();
    next.play_unchecked(mv);

    let mut app = app_from_atomic_fen("4k3/8/8/3p4/4P3/8/8/4K3 b - - 0 1");
    app.mode = Mode::Live;
    app.live_board = Some(prev);
    app.note_live_move(&next);

    let explosion = app.explosion.as_ref().expect("TV capture explodes");
    assert!(explosion.squares.contains(&Square::D5));
    assert!(explosion
        .ghosts
        .iter()
        .any(|ghost| ghost.square == Square::D5));

    // A quiet TV move clears the blast rather than leaving it stale.
    let quiet_prev = next;
    let quiet = find_move(&quiet_prev, Square::E8, Square::E7);
    let mut quiet_next = quiet_prev.clone();
    quiet_next.play_unchecked(quiet);
    app.live_board = Some(quiet_prev);
    app.note_live_move(&quiet_next);
    assert!(app.explosion.is_none());
}

#[test]
fn background_tv_captures_do_not_explode_local_games() {
    let prev =
        position_from_fen("atomic", "4k3/8/8/3p4/4P3/8/8/4K3 w - - 0 1").expect("atomic fen");
    let mv = find_move(&prev, Square::E4, Square::D5);
    let mut next = prev.clone();
    next.play_unchecked(mv);

    let mut app = app_from_atomic_fen("4k3/8/8/8/8/8/8/4K3 w - - 0 1");
    app.live_board = Some(prev);
    app.note_live_move(&next);
    assert!(
        app.explosion.is_none(),
        "the Live background stream must not animate Local play"
    );
}
