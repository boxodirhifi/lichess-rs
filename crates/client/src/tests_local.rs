use super::*;

use super::tests_common::*;

#[test]
fn promoting_opens_the_menu_instead_of_moving() {
    let mut app = app_with_promoting_pawn();
    let e7 = Square::E7;
    let e8 = Square::E8;

    let (x, y) = square_center(&app, e7);
    app.handle_board_click(x, y);
    assert_eq!(app.ui.selected_square(), Some(e7));

    let (x, y) = square_center(&app, e8);
    app.handle_board_click(x, y);

    assert!(
        app.ui.promotion_open(),
        "menu should be open after the click"
    );
    assert_eq!(app.ui.promotion_from(), Some(e7));
    // The pawn has not moved yet.
    assert!(matches!(
        app.board.board().piece_at(e7).map(|p| p.role),
        Some(Role::Pawn)
    ));
    assert!(app.board.board().piece_at(e8).is_none());
    // The game is still White's move.
    assert_eq!(app.side, Color::White);
}

#[test]
fn picking_a_choice_plays_that_piece() {
    let mut app = app_with_promoting_pawn();
    let e7 = Square::E7;
    let e8 = Square::E8;

    let (x, y) = square_center(&app, e7);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, e8);
    app.handle_board_click(x, y);
    assert!(app.ui.promotion_open());

    let (x, y) = choice_center(&app, Role::Knight);
    app.handle_board_click(x, y);

    assert!(!app.ui.promotion_open(), "menu should close after picking");
    assert!(app.board.board().piece_at(e7).is_none());
    assert_eq!(
        app.board.board().piece_at(e8).map(|p| (p.role, p.color)),
        Some((Role::Knight, Color::White))
    );
    assert_eq!(app.side, Color::Black);
}

#[test]
fn every_choice_produces_its_piece() {
    for kind in [Role::Queen, Role::Rook, Role::Bishop, Role::Knight] {
        let mut app = app_with_promoting_pawn();
        let e7 = Square::E7;
        let e8 = Square::E8;

        let (x, y) = square_center(&app, e7);
        app.handle_board_click(x, y);
        let (x, y) = square_center(&app, e8);
        app.handle_board_click(x, y);

        let (x, y) = choice_center(&app, kind);
        app.handle_board_click(x, y);

        assert_eq!(
            app.board.board().piece_at(e8).map(|p| p.role),
            Some(kind),
            "wrong piece for {kind:?}"
        );
    }
}

#[test]
fn clicking_away_from_the_menu_dismisses_it() {
    let mut app = app_with_promoting_pawn();
    let e7 = Square::E7;
    let e8 = Square::E8;

    let (x, y) = square_center(&app, e7);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, e8);
    app.handle_board_click(x, y);
    assert!(app.ui.promotion_open());

    // A click on the far corner of the window is not a choice.
    app.handle_board_click(2.0, 2.0);

    assert!(!app.ui.promotion_open());
    // The pawn is still on the 7th rank and still selected, so the player
    // can pick another piece without re-selecting.
    assert!(matches!(
        app.board.board().piece_at(e7).map(|p| p.role),
        Some(Role::Pawn)
    ));
    assert_eq!(app.ui.selected_square(), Some(e7));
}

#[test]
fn closing_the_menu_keeps_the_pawn_selected() {
    let mut app = app_with_promoting_pawn();
    let e7 = Square::E7;
    let e8 = Square::E8;

    let (x, y) = square_center(&app, e7);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, e8);
    app.handle_board_click(x, y);
    assert!(app.ui.promotion_open());

    // What Escape runs; the pawn stays put and selected.
    app.ui.close_promotion();
    assert!(!app.ui.promotion_open());
    assert!(matches!(
        app.board.board().piece_at(e7).map(|p| p.role),
        Some(Role::Pawn)
    ));
    assert_eq!(app.ui.selected_square(), Some(e7));
}

#[test]
fn clicking_the_king_destination_castles() {
    let mut app = app_from_fen("4k3/8/8/8/8/8/8/R3K2R w KQ - 0 1");

    let (x, y) = square_center(&app, Square::E1);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, Square::G1);
    app.handle_board_click(x, y);

    assert_eq!(
        app.board.board().piece_at(Square::G1).map(|p| p.role),
        Some(Role::King)
    );
    assert_eq!(
        app.board.board().piece_at(Square::F1).map(|p| p.role),
        Some(Role::Rook)
    );
    assert!(app.board.board().piece_at(Square::H1).is_none());
    assert_eq!(app.side, Color::Black);
}

#[test]
fn ordinary_still_moves_immediately() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    let d2 = Square::D2;
    let d4 = Square::D4;

    // A pawn on d2 is not promoting, so a two-square push just happens.
    let (x, y) = square_center(&app, d2);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, d4);
    app.handle_board_click(x, y);

    assert!(!app.ui.promotion_open());
    assert!(app.board.board().piece_at(d4).is_some());
    assert_eq!(app.side, Color::Black);
}

#[test]
fn drag_start_selects_and_lifts_the_piece() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    let e2 = Square::E2;

    let (x, y) = square_center(&app, e2);
    app.handle_mouse_press(x, y);

    assert_eq!(app.ui.selected_square(), Some(e2));
    assert_eq!(app.ui.dragging_square(), Some(e2));
    assert!(app.ui.is_dragging());
    assert!(!app.ui.drag_moved(), "the press alone is not a drag yet");
    assert_eq!(
        app.ui.dragging_piece(&app.board),
        Some((e2, Role::Pawn, Color::White))
    );
    // The legal targets are already highlighted while dragging.
    assert!(app.ui.is_move_target(Square::E4));
}

#[test]
fn drag_release_over_a_legal_target_plays_the_move() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    let e2 = Square::E2;
    let e4 = Square::E4;

    let (x, y) = square_center(&app, e2);
    app.handle_mouse_press(x, y);
    let (x, y) = square_center(&app, e4);
    assert!(
        app.handle_cursor_moved(x, y),
        "the followed cursor needs a redraw"
    );
    assert!(app.ui.drag_moved());

    assert!(app.handle_mouse_release(x, y));
    assert_eq!(
        app.board.board().piece_at(e4).map(|p| (p.role, p.color)),
        Some((Role::Pawn, Color::White))
    );
    assert!(app.board.board().piece_at(e2).is_none());
    assert_eq!(app.side, Color::Black);
    assert!(!app.ui.is_dragging());
    assert_eq!(app.ui.selected_square(), None);
}

#[test]
fn drag_release_elsewhere_cancels_the_move() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    let e2 = Square::E2;

    // Released on an unrelated square: the pawn goes back and the
    // selection clears.
    let (px, py) = square_center(&app, e2);
    app.handle_mouse_press(px, py);
    let (x, y) = square_center(&app, Square::A3);
    app.handle_cursor_moved(x, y);
    app.handle_mouse_release(x, y);

    assert_eq!(
        app.board.board().piece_at(e2).map(|p| p.role),
        Some(Role::Pawn)
    );
    assert!(app.board.board().piece_at(Square::A3).is_none());
    assert_eq!(app.side, Color::White);
    assert!(!app.ui.is_dragging());
    assert_eq!(app.ui.selected_square(), None);

    // Released outside the board does the same.
    let (px, py) = square_center(&app, e2);
    app.handle_mouse_press(px, py);
    app.handle_cursor_moved(2.0, 2.0);
    app.handle_mouse_release(2.0, 2.0);

    assert!(app.board.board().piece_at(e2).is_some());
    assert!(!app.ui.is_dragging());
    assert_eq!(app.ui.selected_square(), None);
}

#[test]
fn a_click_is_still_a_click() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    let e2 = Square::E2;
    let e4 = Square::E4;

    // Press and release in place: click-to-select keeps working and the
    // drag must not clear the selection.
    let (x, y) = square_center(&app, e2);
    app.handle_mouse_press(x, y);
    assert!(app.handle_mouse_release(x, y));
    assert_eq!(app.ui.selected_square(), Some(e2));
    assert!(!app.ui.is_dragging());

    // The second click on a highlighted square plays the move, exactly as
    // before, and does not start a drag of the released piece.
    let (x, y) = square_center(&app, e4);
    app.handle_mouse_press(x, y);
    assert!(app.board.board().piece_at(e4).is_some());
    assert!(!app.ui.is_dragging());
    app.handle_mouse_release(x, y);
    assert!(!app.ui.is_dragging());
    assert_eq!(app.ui.selected_square(), None);
}

#[test]
fn dragging_a_pawn_to_the_last_rank_opens_the_promotion_menu() {
    let mut app = app_with_promoting_pawn();
    let e7 = Square::E7;
    let e8 = Square::E8;

    let (x, y) = square_center(&app, e7);
    app.handle_mouse_press(x, y);
    let (x, y) = square_center(&app, e8);
    app.handle_cursor_moved(x, y);
    app.handle_mouse_release(x, y);

    assert!(
        app.ui.promotion_open(),
        "menu opens on release, as with a click"
    );
    assert_eq!(app.ui.promotion_from(), Some(e7));
    assert!(!app.ui.is_dragging());
    // The pawn has not moved yet: the choice picks the promotion piece.
    assert!(matches!(
        app.board.board().piece_at(e7).map(|p| p.role),
        Some(Role::Pawn)
    ));
    assert!(app.board.board().piece_at(e8).is_none());

    let (x, y) = choice_center(&app, Role::Knight);
    app.handle_board_click(x, y);
    assert!(!app.ui.promotion_open());
    assert_eq!(
        app.board.board().piece_at(e8).map(|p| (p.role, p.color)),
        Some((Role::Knight, Color::White))
    );
}

#[test]
fn pocket_click_then_target_click_drops_the_piece() {
    let mut app = app_from_crazyhouse_fen("4k3/8/8/8/8/8/8/4K3[Q] w - - 0 1");
    app.sync_pockets();
    let icon = *app.ui.pockets(Color::White).first().expect("pocket queen");
    assert_eq!(icon.role, Role::Queen);

    // Clicking the pocket icon clears any board selection and lights up
    // the legal landing squares.
    app.handle_board_click(
        icon.rect.x + icon.rect.w * 0.5,
        icon.rect.y + icon.rect.h * 0.5,
    );
    assert_eq!(app.ui.selected_square(), None);
    assert_eq!(app.ui.selected_pocket_piece(), Some(Role::Queen));
    assert!(app.ui.is_move_target(Square::D4));

    // Clicking a highlighted square plays the drop through apply_move.
    let (x, y) = square_center(&app, Square::D4);
    app.handle_board_click(x, y);
    assert_eq!(
        app.board
            .board()
            .piece_at(Square::D4)
            .map(|p| (p.role, p.color)),
        Some((Role::Queen, Color::White))
    );
    let pockets = app.board.pockets().expect("crazyhouse pockets");
    assert_eq!(*pockets.get(Color::White).get(Role::Queen), 0);
    assert_eq!(app.ui.selected_pocket_piece(), None);
    assert!(!app.ui.is_move_target(Square::D4));
    assert_eq!(app.history.last().map(String::as_str), Some("Q@d4"));
    assert_eq!(app.board.turn(), Color::Black);
}

#[test]
fn dragging_from_the_pocket_drops_on_a_target() {
    let mut app = app_from_crazyhouse_fen("r3k3/8/8/8/8/8/8/4K3[N] w - - 0 1");
    app.sync_pockets();
    let icon = *app.ui.pockets(Color::White).first().expect("pocket knight");
    let (px, py) = (
        icon.rect.x + icon.rect.w * 0.5,
        icon.rect.y + icon.rect.h * 0.5,
    );

    app.handle_mouse_press(px, py);
    assert_eq!(app.ui.selected_pocket_piece(), Some(Role::Knight));
    assert_eq!(app.ui.dragging_pocket_piece(), Some(Role::Knight));
    assert_eq!(app.ui.dragging_square(), None);

    let (x, y) = square_center(&app, Square::F6);
    assert!(app.handle_cursor_moved(x, y));
    assert!(app.handle_mouse_release(x, y));

    assert_eq!(
        app.board
            .board()
            .piece_at(Square::F6)
            .map(|p| (p.role, p.color)),
        Some((Role::Knight, Color::White))
    );
    let pockets = app.board.pockets().expect("crazyhouse pockets");
    assert_eq!(*pockets.get(Color::White).get(Role::Knight), 0);
    assert!(!app.ui.is_dragging());
    assert_eq!(app.ui.selected_pocket_piece(), None);
    assert_eq!(app.board.turn(), Color::Black);
}

#[test]
fn pocket_drag_released_elsewhere_cancels_without_moving() {
    let mut app = app_from_crazyhouse_fen("r3k3/8/8/8/8/8/8/4K3[N] w - - 0 1");
    app.sync_pockets();
    let icon = *app.ui.pockets(Color::White).first().expect("pocket knight");
    let (px, py) = (
        icon.rect.x + icon.rect.w * 0.5,
        icon.rect.y + icon.rect.h * 0.5,
    );

    // Released outside the board: nothing is dropped and the pocket
    // selection clears.
    app.handle_mouse_press(px, py);
    app.handle_cursor_moved(2.0, 2.0);
    app.handle_mouse_release(2.0, 2.0);
    assert!(!app.ui.is_dragging());
    assert_eq!(app.ui.selected_pocket_piece(), None);
    assert_eq!(app.board.turn(), Color::White);
    let pockets = app.board.pockets().expect("crazyhouse pockets");
    assert_eq!(*pockets.get(Color::White).get(Role::Knight), 1);

    // Released on an occupied, non-target square: still no drop.
    app.handle_mouse_press(px, py);
    let (x, y) = square_center(&app, Square::E1);
    app.handle_cursor_moved(x, y);
    app.handle_mouse_release(x, y);
    assert!(!app.ui.is_dragging());
    assert_eq!(app.ui.selected_pocket_piece(), None);
    assert_eq!(
        app.board.board().piece_at(Square::E1).map(|p| p.role),
        Some(Role::King)
    );
    let pockets = app.board.pockets().expect("crazyhouse pockets");
    assert_eq!(*pockets.get(Color::White).get(Role::Knight), 1);
}

#[test]
fn only_the_side_to_move_has_a_usable_local_pocket() {
    let mut app = app_from_crazyhouse_fen("4k3/8/8/8/8/8/8/4K3[Nn] b - - 0 1");
    app.sync_pockets();
    assert!(app.ui.pockets(Color::Black).iter().all(|p| p.interactive));
    assert!(app.ui.pockets(Color::White).iter().all(|p| !p.interactive));
    // The dimmed pocket does not even hit-test.
    let icon = *app.ui.pockets(Color::White).first().expect("pocket knight");
    app.handle_board_click(
        icon.rect.x + icon.rect.w * 0.5,
        icon.rect.y + icon.rect.h * 0.5,
    );
    assert_eq!(app.ui.selected_pocket_piece(), None);
}

#[test]
fn locally_played_moves_become_the_last_move_highlight() {
    let mut app = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    let (x, y) = square_center(&app, Square::E2);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, Square::E4);
    app.handle_board_click(x, y);
    assert_eq!(app.ui.last_move(), Some((Square::E2, Square::E4)));

    // Castling highlights the king's origin and destination.
    let mut app = app_from_fen("4k3/8/8/8/8/8/8/R3K2R w KQ - 0 1");
    let (x, y) = square_center(&app, Square::E1);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, Square::G1);
    app.handle_board_click(x, y);
    assert_eq!(app.ui.last_move(), Some((Square::E1, Square::G1)));

    // Promoting records the pawn move onto the last rank.
    let mut app = app_with_promoting_pawn();
    let (x, y) = square_center(&app, Square::E7);
    app.handle_board_click(x, y);
    let (x, y) = square_center(&app, Square::E8);
    app.handle_board_click(x, y);
    let (x, y) = choice_center(&app, Role::Queen);
    app.handle_board_click(x, y);
    assert_eq!(app.ui.last_move(), Some((Square::E7, Square::E8)));
}

#[test]
fn local_moves_stop_when_the_game_is_over() {
    // A mate whatever how it is reached, nothing may follow.
    let mut app =
        app_from_fen("r1bqk1nr/pppp1Qpp/2n5/2b1p3/2B1P3/8/PPPP1PPP/RNB1K1NR b KQkq - 0 4");
    assert!(app.local_game_over());
    assert!(app.board.board().piece_at(Square::E1).is_some());

    // A move that would be legal on a living board must be rejected by
    // the end guard (e.g. a promotion picked with the menu still open).
    let probe = app_from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1");
    let blocked = find_move(&probe.board, Square::E2, Square::E4);
    let before = app.board.board().occupied();
    app.apply_move(blocked);

    assert_eq!(
        app.board.board().occupied(),
        before,
        "the terminal board is untouched"
    );
    assert!(app.history.is_empty());
}
