use super::*;

/// An online game in progress.
pub(super) struct OnlineGame {
    pub(super) game_id: String,
    /// Initial position as sent by `gameFull` (`"startpos"` or a FEN); the
    /// authoritative board is always rebuilt from this plus the whole move
    /// list, so a missed frame cannot leave a stale position behind.
    pub(super) initial_fen: String,
    /// What the player sees: the server board plus, while a move is in flight,
    /// the optimistic local move.
    pub(super) board: VariantPosition,
    /// The last position the server confirmed.
    pub(super) server_board: VariantPosition,
    /// UCI tokens from the last stream frame.
    pub(super) server_moves: Vec<String>,
    /// Our move that has not been confirmed yet.
    pub(super) pending: Option<PendingMove>,
    pub(super) my_color: Color,
    pub(super) white_name: String,
    pub(super) black_name: String,
    pub(super) white_rating: u32,
    pub(super) black_rating: u32,
    pub(super) white_clock: f64,
    pub(super) black_clock: f64,
    pub(super) last_update: Instant,
    pub(super) game_over: bool,
    pub(super) winner: Option<Color>,
}

/// A move applied optimistically: its UCI spelling and the move-list index it
/// must occupy once the server echoes it.
pub(super) struct PendingMove {
    pub(super) uci: String,
    pub(super) index: usize,
}

pub(super) enum OnlineState {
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
    pub(super) fn game(&self) -> Option<&OnlineGame> {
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
    pub(super) fn active_mut(&mut self) -> Option<&mut OnlineGame> {
        match self {
            OnlineState::Active(game) => Some(game),
            _ => None,
        }
    }

    pub(super) fn is_startable(&self) -> bool {
        matches!(
            self,
            OnlineState::Idle | OnlineState::Finished(_) | OnlineState::Failed { .. }
        )
    }
}

impl App {
    /// Open the Stage 2 challenge panel instead of starting the flow
    /// immediately. The token file is created (0600) here so the user has a
    /// place to paste it; a missing token is shown inside the panel, not as a
    /// failed game, because the panel is still open for correction.
    pub(super) fn open_challenge_panel(&mut self) {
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
    pub(super) fn panel_color(&self) -> lichess::ChallengeColor {
        match self.ui.challenge_color_index() {
            0 => lichess::ChallengeColor::White,
            1 => lichess::ChallengeColor::Black,
            _ => lichess::ChallengeColor::Random,
        }
    }

    /// Build a validated challenge from the panel's current selections. Split
    /// from submission so the validation is testable without a worker.
    pub(super) fn panel_challenge_request(&self) -> Result<lichess::ChallengeRequest, String> {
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
    pub(super) fn panel_seek_request(&self) -> Result<lichess::SeekRequest, String> {
        let (limit, increment) = self.ui.challenge_clock();
        lichess::SeekRequest::new(true, limit, increment, lichess::ChallengeColor::Random)
            .map_err(|e| e.to_string())
    }

    /// The token for an online flow; seeds `self.token` and reports a missing
    /// token inside the still-open challenge panel.
    pub(super) fn online_token(&mut self) -> Option<lichess::Token> {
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
    pub(super) fn start_random_seek(&mut self) {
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
    pub(super) fn submit_challenge(&mut self) {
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
    pub(super) fn handle_challenge_key(&mut self, code: KeyCode, text: Option<&str>) -> bool {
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
    pub(super) fn handle_challenge_click(&mut self, x: f32, y: f32) {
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
    pub(super) fn on_online_challenge_created(&mut self, challenge_id: String) {
        if matches!(self.online, OnlineState::Challenging) {
            log::info!("Challenge {challenge_id} sent; waiting for acceptance");
            self.online = OnlineState::WaitingAccept { challenge_id };
        }
    }

    /// `gameFull`: set up the running game and enter `Active` (or `Finished`
    /// when the first frame already carries a terminal status).
    pub(super) fn on_online_full(&mut self, full: lichess::GameFull) {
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
            self.history = san_replay(&initial_fen, &server_moves);
            self.ui.set_last_move(last_move_of(&initial_fen, &server_moves));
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
    pub(super) fn on_online_state(&mut self, state: lichess::GameState) {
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
    pub(super) fn on_online_move_rejected(&mut self, message: String) {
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
    pub(super) fn on_online_failed(&mut self, message: String) {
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
}

impl App {
    /// Which board clicks operate on: the local one in local play, the
    /// online one while a Board API game is running.
    pub(super) fn active_board(&mut self) -> Option<&mut VariantPosition> {
        match self.mode {
            Mode::Local => Some(&mut self.board),
            Mode::Play => self.online.active_mut().map(|game| &mut game.board),
            Mode::Live => None,
        }
    }

    /// Post a played move to Lichess in the background. The board already
    /// advanced optimistically; the stream confirms (or a failure rolls back).
    pub(super) fn post_online_move(&mut self, mv: Move) {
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
    pub(super) fn online_game(&self) -> Option<&OnlineGame> {
        self.online.game()
    }

    /// Show the Takeback / Draw / Resign row only while a Board API game is
    /// running and movable; a finished or failed game keeps the final board
    /// but has nothing to send.
    pub(super) fn sync_controls(&mut self) {
        let visible = self.mode == Mode::Play
            && matches!(&self.online, OnlineState::Active(game) if !game.game_over);
        self.ui.set_controls_visible(visible);
    }

    /// Send a takeback/draw offer or a resignation. The notice is optimistic
    /// ("... sent"); the game stream reports the real outcome, and a transport
    /// failure replaces the notice with a redacted message.
    pub(super) fn send_control(&mut self, kind: ui::ControlKind) {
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
}
