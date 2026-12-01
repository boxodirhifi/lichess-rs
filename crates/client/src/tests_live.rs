use super::*;

use super::tests_common::*;

#[test]
fn dragging_does_nothing_in_live_mode() {
    let mut app = app_with_live_game();
    let e2 = Square::E2;

    let (x, y) = square_center(&app, e2);
    app.handle_mouse_press(x, y);
    assert!(!app.ui.is_dragging());
    assert_eq!(app.ui.selected_square(), None);

    let (x, y) = square_center(&app, Square::E4);
    assert!(!app.handle_cursor_moved(x, y));
    assert!(!app.handle_mouse_release(x, y));
    assert!(!app.ui.is_dragging());
    assert!(app
        .live_board
        .as_ref()
        .expect("live board")
        .board()
        .piece_at(e2)
        .is_some());
    assert!(app
        .live_board
        .as_ref()
        .expect("live board")
        .board()
        .piece_at(Square::E4)
        .is_none());
}

#[test]
fn live_crazyhouse_pockets_are_display_only() {
    let mut app = app_from_crazyhouse_fen("4k3/8/8/8/8/8/8/4K3[Q] w - - 0 1");
    let live = app.board.clone();
    app.mode = Mode::Live;
    app.live_board = Some(live);
    app.sync_pockets();

    assert_eq!(app.ui.pockets(Color::White).len(), 1);
    assert!(app.ui.pockets(Color::White).iter().all(|p| !p.interactive));
    let icon = *app.ui.pockets(Color::White).first().expect("pocket queen");
    app.handle_board_click(
        icon.rect.x + icon.rect.w * 0.5,
        icon.rect.y + icon.rect.h * 0.5,
    );
    assert_eq!(app.ui.selected_pocket_piece(), None);
    assert!(!app.ui.is_dragging());
}

#[test]
fn tv_positions_highlight_the_derived_move_and_clear_on_a_gap() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    app.mode = Mode::Live;
    let start = VariantPosition::default();
    app.live_board = Some(start.clone());

    // One legal move away: the highlight is exact.
    let mut after_e4 = start;
    play_uci(&mut after_e4, "e2e4");
    app.note_live_move(&after_e4);
    assert_eq!(app.ui.last_move(), Some((Square::E2, Square::E4)));
    assert_eq!(app.history, vec!["e4"]);
    app.live_board = Some(after_e4.clone());

    // Three plies arrived between events: nothing matches, so no tint
    // rather than a wrong one.
    let mut far = after_e4;
    play_uci(&mut far, "e7e5");
    play_uci(&mut far, "g1f3");
    app.note_live_move(&far);
    assert_eq!(app.ui.last_move(), None);
    // The un-derived moves are not invented in the history either.
    assert_eq!(app.history, vec!["e4"]);
}

#[test]
fn background_tv_leaves_local_ui_untouched() {
    // Regression: the TV stream keeps warming `live_board` in every mode.
    // Its frames must never repaint a Local game's last-move tint or mix
    // the TV game's SAN into the Local history.
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    let (x, y) = square_center(&app, Square::E2);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, Square::E4);
    app.handle_board_click(x, y);
    assert_eq!(app.ui.last_move(), Some((Square::E2, Square::E4)));
    assert_eq!(app.history, vec!["e4"]);

    // A background TV frame from a different game arrives.
    let prev =
        position_from_fen("atomic", "4k3/8/8/3p4/4P3/8/8/4K3 w - - 0 1").expect("atomic fen");
    let mv = find_move(&prev, Square::E4, Square::D5);
    let mut next = prev.clone();
    next.play_unchecked(mv);
    app.live_board = Some(prev);
    app.note_live_move(&next);

    assert_eq!(app.ui.last_move(), Some((Square::E2, Square::E4)));
    assert_eq!(app.history, vec!["e4"]);
    assert!(app.explosion.is_none());
}

#[test]
fn featured_game_clear_reaches_only_the_live_view() {
    // Regression: a featured-game rotation clears the Live view, but must
    // not wipe a Local game's tint and history.
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    let (x, y) = square_center(&app, Square::E2);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, Square::E4);
    app.handle_board_click(x, y);
    assert_eq!(app.ui.last_move(), Some((Square::E2, Square::E4)));
    assert_eq!(app.history, vec!["e4"]);

    app.on_featured_game(
        "best".to_string(),
        "rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b e3 0 1".to_string(),
        "Anish".to_string(),
        2700,
        "Nakamura".to_string(),
        2800,
        600,
        600,
    );
    assert_eq!(app.ui.last_move(), Some((Square::E2, Square::E4)));
    assert_eq!(app.history, vec!["e4"]);

    // The same event with Live on screen resets the view.
    app.mode = Mode::Live;
    app.on_featured_game(
        "atomic".to_string(),
        "r2k1b1r/pp3Bp1/2p2p2/4p2p/3PP3/2P2P2/PP4P1/R4K2 b - - 0 15".to_string(),
        "Anish".to_string(),
        2700,
        "Nakamura".to_string(),
        2800,
        600,
        600,
    );
    assert_eq!(app.ui.last_move(), None);
    assert!(app.history.is_empty());
}
