use super::*;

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

pub(super) fn lichess_worker(proxy: EventLoopProxy<NetEvent>) {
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
pub(super) fn config_watcher(proxy: EventLoopProxy<NetEvent>, dir: PathBuf) {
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
pub(super) fn read_opponent() -> Option<String> {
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

/// Turn an upstream Board API error into a short, user-readable message. The
/// full (redacted) detail still goes to the log, so debugging keeps the status
/// and transport context without dumping it into the banner.
pub(super) fn online_error(
    context: &str,
    error: &lichess::Error,
    token: &lichess::Token,
) -> String {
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

/// Long-running online play worker: validate the token, create the
/// challenge, wait for acceptance, then stream the game to the event loop
/// until it ends. Every failure is a safe, token-free message.
pub(super) fn online_worker(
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
pub(super) fn online_seek_worker(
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
pub(super) fn stream_started_game(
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



/// Outcome of classifying a stream result for the reconnect logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamOutcome {
    /// The game is finished; no reconnect needed.
    Done,
    /// The stream ended normally (EOF); try reconnecting.
    Reconnect,
    /// A permanent failure; stop retrying.
    Failed(&'static str),
}

/// Classify a stream result into a `StreamOutcome`.
///
/// `game_over` — true if the game has already ended (a terminal state was
///               received via `OnlineFull` or `OnlineState`).
/// `opened`      — true if the very first `gameFull` event was received.
/// `reconnects`  — how many reconnects have already been attempted (for
///                 the budget check).
#[allow(dead_code)]
fn classify(
    result: &Result<(), lichess::Error>,
    game_over: bool,
    #[allow(unused_variables)] opened: bool,
    #[allow(unused_variables)] reconnects: u32,
) -> StreamOutcome {
    use lichess::Error::*;
    // EOF / stream closed
    if let Err(e) = result {
        let io = matches!(e, Io(_));
        let not_found = matches!(e, HttpStatus { status: 404, .. });
        if !opened {
            // Before the game was even open: 404 means "not created yet",
            // retry a few times; anything else is a hard failure.
            if not_found {
                return StreamOutcome::Reconnect; // will hit the retry budget loop
            }
            return StreamOutcome::Failed("Game stream failed");
        }
        // After the game was open:
        if game_over || io {
            // EOF after a terminal state → done; Io mid-game → reconnect.
            if game_over {
                return StreamOutcome::Done;
            }
            return StreamOutcome::Reconnect;
        }
        // Non-IO, non-404 error after open → permanent failure.
        return StreamOutcome::Failed("Game stream error");
    }
    // Success (Ok(())): if the game is already over, done; otherwise reconnect.
    if game_over {
        return StreamOutcome::Done;
    }
    StreamOutcome::Reconnect
}

/// Map Board API stream events onto the app's event enum.
/// Map Board API stream events onto the app's event enum.
pub(super) fn forward_board_event(
    proxy: &EventLoopProxy<NetEvent>,
    event: lichess::BoardStreamEvent,
) {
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
