//! Runs the [`SessionMachine`] against real connections until the character is in the world, then
//! starts gameplay.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::{Duration, sleep};

use eqoxide_core::game_state::GameState;
use eqoxide_core::session::{ServerTarget, Secret, SessionPhase};
use eqoxide_ipc::{
    RespawnReq,
    CampCmd, CampReq, CampTarget, ControllerSlots, DoorsShared, NetHealthShared, SessionSlots,
};

use super::autopilot::{next_command, stall_reason, Profile};
use super::machine::{Action, Link, SessionMachine};
use crate::action_loop::{publish_doors, ActionLoop, ActionLoopSlots};
use crate::gameplay::{record_app_packet, run_gameplay_phase, GameplayEnd, GameplayLifecycle};
use crate::login::WorldCredentials;
use crate::packet_handler::apply_packet;
use crate::transport::{AppPacket, EqStream};

const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
const RETRY_DELAY: Duration = Duration::from_secs(3);
/// The time that a login, a world choice or a zone entry may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(120);
/// The time that the world server has to answer a character request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Runs the pre-game session and then gameplay.
///
/// `profile` supplies the commands of a launch until a view submits one through `session`. An
/// `attended` client has a view that can submit commands, so a stalled session waits for that
/// view. Without a view a stalled session ends with the reason as an error. A lost connection or a
/// timeout is retried up to `max_retries` logins.
pub async fn run_session(
    profile: Profile,
    max_retries: u32,
    attended: bool,
    slots: ActionLoopSlots,
    lifecycle: GameplayLifecycle,
    session: SessionSlots,
    auth: Option<AuthHook>,
) -> Result<(), String> {
    let pregame = Pregame {
        profile,
        max_retries,
        attended,
        net_health: lifecycle.net_health.clone(),
        controller: slots.controller.clone(),
        doors: slots.interact.doors_shared.clone(),
        session,
        camp: lifecycle.camp.clone(),
        shutdown: lifecycle.shutdown.clone(),
        auth,
    };
    let mut machine = SessionMachine::new();
    let mut autopilot = true;
    let mut actions = Vec::new();
    loop {
        let Some(entered) = enter_world(&pregame, &mut machine, &mut autopilot, actions).await? else {
            return Ok(());
        };
        let Entered { stream, net_rx, gs, character, credentials } = entered;

        // publish through `publish_entities` so that positions arrive with poses (#643)
        let n = slots.world.publish_entities(&gs.world.entities);
        tracing::info!("NAV: entity map seeded with {} entities", n);
        if !gs.world.zone_points.is_empty() {
            *slots.world.zone_points.lock().unwrap() = gs.world.zone_points.clone();
            tracing::info!("NAV: {} zone points seeded", gs.world.zone_points.len());
        }
        let action_loop = enter_game(&slots);
        let end = run_gameplay_phase(
            stream, net_rx, gs, character, action_loop, credentials, lifecycle.clone(), attended,
        ).await;
        let next = after_gameplay(
            end, attended, &mut machine, &pregame.session, &slots, &lifecycle.camp_until, &lifecycle.respawn,
        );
        let Some(next) = next else {
            return Ok(());
        };
        // the profile stops here, another run of the profile would enter the same character
        autopilot = false;
        actions = next;
    }
}

/// Leaves the world once the gameplay phase ends with `end`, and returns the actions that the next
/// pre-game phase performs, or `None` if the session is over.
///
/// A server drop ends the session of a client that is not `attended`. An attended client returns
/// to the login.
fn after_gameplay(
    end: GameplayEnd,
    attended: bool,
    machine: &mut SessionMachine,
    session: &SessionSlots,
    slots: &ActionLoopSlots,
    camp_until: &eqoxide_ipc::CampUntil,
    respawn: &RespawnReq,
) -> Option<Vec<Action>> {
    let dropped = end == GameplayEnd::SessionDropped;
    if dropped {
        publish_drop(machine, session);
        if !attended {
            return None;
        }
    }
    leave_world(slots, respawn);
    // a drop can interrupt a camp
    *camp_until.lock().unwrap() = None;
    Some(if dropped { Vec::new() } else { machine.camped() })
}

/// Publishes that the server ended the zone session of the character.
fn publish_drop(machine: &mut SessionMachine, session: &SessionSlots) {
    machine.dropped();
    session.publish(machine.snapshot());
}

/// Constructs the [`ActionLoop`] of one character in the world.
fn enter_game(slots: &ActionLoopSlots) -> ActionLoop {
    // a view can queue a command while no character is in the world
    slots.command.discard_queued();
    ActionLoop::new(slots.clone())
}

/// Removes the state that belongs to the character that left the world.
fn leave_world(slots: &ActionLoopSlots, respawn: &RespawnReq) {
    slots.command.discard_queued();
    *slots.controller.controller_view.lock().unwrap() = Default::default();
    *slots.controller.pos_correction.lock().unwrap() = None;
    // the event ids of the next character start again at 1
    *slots.chat.game_event_cursor.lock().unwrap() = 0;
    slots.interact.doors_shared.lock().unwrap().clear();
    *respawn.lock().unwrap() = false;
}

/// Prepares the account that the login server accepted. The hook blocks, so the session driver
/// runs the hook on a blocking thread. The `Err` value is the reason that ends the login.
pub type AuthHook = std::sync::Arc<dyn Fn(&ServerTarget, &str, &Secret) -> Result<(), String> + Send + Sync>;

/// The inputs of [`enter_world`].
struct Pregame {
    profile: Profile,
    max_retries: u32,
    attended: bool,
    net_health: NetHealthShared,
    controller: ControllerSlots,
    doors: DoorsShared,
    session: SessionSlots,
    camp: CampReq,
    shutdown: std::sync::Arc<AtomicBool>,
    auth: Option<AuthHook>,
}

/// A zone connection with a character in the world.
struct Entered {
    stream: EqStream,
    net_rx: UnboundedReceiver<AppPacket>,
    gs: GameState,
    character: String,
    credentials: WorldCredentials,
}

/// The connection of the session and the state gathered from its packets.
struct Connection {
    stream: Option<EqStream>,
    link: Link,
    net_tx: UnboundedSender<AppPacket>,
    net_rx: UnboundedReceiver<AppPacket>,
    gs: GameState,
    /// The running [`AuthHook`].
    auth: Option<tokio::task::JoinHandle<Result<(), String>>>,
}

impl Connection {
    fn new() -> Self {
        let (net_tx, net_rx) = mpsc::unbounded_channel();
        Connection { stream: None, link: Link::Login, net_tx, net_rx, gs: GameState::new(), auth: None }
    }
}

/// #419: stamps liveness through `record_app_packet`, the single writer of the liveness fields.
fn record_login_liveness(net_health: &NetHealthShared, now: Instant) {
    record_app_packet(&mut net_health.lock().unwrap(), now);
}

/// Performs `actions` in order. Returns the character name once gameplay can start.
///
/// A failed attempt leaves no door roster published, because no zone was entered (#1022).
async fn perform(
    actions: Vec<Action>,
    machine: &mut SessionMachine,
    connection: &mut Connection,
    pregame: &Pregame,
) -> Option<String> {
    let mut queue = std::collections::VecDeque::from(actions);
    while let Some(action) = queue.pop_front() {
        match action {
            Action::Send { opcode, payload } => {
                if let Some(stream) = connection.stream.as_mut() {
                    stream.send_app_packet(opcode, &payload);
                }
            }
            Action::Close => {
                pregame.doors.lock().unwrap().clear();
                connection.stream = None;
                connection.gs = GameState::new();
                connection.auth = None;
            }
            Action::Authenticated { username, password } => match pregame.auth.clone() {
                Some(hook) => {
                    let server = machine.snapshot().server.clone().unwrap_or_default();
                    connection.auth = Some(tokio::task::spawn_blocking(move || hook(&server, &username, &password)));
                }
                None => queue.extend(machine.authenticated(Ok(()))),
            },
            Action::Connect { link, host, port } => {
                connection.stream = None;
                match link {
                    // a new login drops every packet of the earlier attempt
                    Link::Login => *connection = Connection::new(),
                    Link::World => sleep(Duration::from_millis(100)).await,
                    Link::Zone => sleep(Duration::from_millis(800)).await,
                }
                let name = match link {
                    Link::Login => "Login",
                    Link::World => "World",
                    Link::Zone => "Zone",
                };
                tracing::info!("EQ: connecting to {name} server {host}:{port}");
                let connected = EqStream::connect(
                    &host, port, connection.net_tx.clone(), pregame.net_health.clone(),
                ).await.map_err(|e| e.to_string());
                match connected {
                    Ok(stream) => {
                        // a drop mark of the replaced connection does not apply to this one
                        pregame.net_health.lock().unwrap().session_drop = None;
                        connection.stream = Some(stream);
                        connection.link = link;
                        if link == Link::Zone {
                            // clear the published view together with the door and spawn state (#846)
                            pregame.controller.begin_zone_in(&mut connection.gs);
                        }
                        queue.extend(machine.connected(link));
                    }
                    Err(e) => queue.extend(machine.lost(&format!("{name} server connection failed: {e}"))),
                }
            }
            Action::EnterGame { character } => return Some(character),
        }
    }
    None
}

/// Performs `actions`, then runs the pre-game session until a character is in the world. Returns
/// `None` after a shutdown request.
async fn enter_world(
    pregame: &Pregame,
    machine: &mut SessionMachine,
    autopilot: &mut bool,
    actions: Vec<Action>,
) -> Result<Option<Entered>, String> {
    let mut connection = Connection::new();
    let mut attempt = 1;
    let mut waiting: Option<(&'static str, Instant)> = None;
    let mut failure: Option<String> = None;
    let mut phase = SessionPhase::Server;
    let mut last_keepalive = Instant::now();

    // publish before the actions run so that a view sees the pending command
    pregame.session.publish(machine.snapshot());
    perform(actions, machine, &mut connection, pregame).await;

    loop {
        if pregame.shutdown.load(Ordering::Relaxed) {
            return Ok(None);
        }

        // there is no zone to camp out of, so drop the command unless the command quits the client
        let camp = pregame.camp.lock().unwrap().take();
        if let Some(CampCmd::Start(CampTarget::Desktop) | CampCmd::Toggle(CampTarget::Desktop)) = camp {
            pregame.shutdown.store(true, Ordering::Relaxed);
            return Ok(None);
        }

        // a view command takes over from the profile for the rest of the session
        let command = match pregame.session.take() {
            Some(command) => {
                *autopilot = false;
                Some(command)
            }
            None if *autopilot => next_command(&machine.snapshot(), &pregame.profile),
            None => None,
        };
        let actions = command.map(|c| machine.command(c)).unwrap_or_default();
        // publish before the actions run so that a view sees the pending command
        pregame.session.publish(machine.snapshot());
        let mut entered = perform(actions, machine, &mut connection, pregame).await;

        if let Some(stream) = connection.stream.as_mut() {
            stream.poll_recv();
            stream.poll_resend(); // retransmit un-ACKed reliables (#254)
            if last_keepalive.elapsed() > KEEPALIVE_INTERVAL {
                // ignore a failed send, `transmit` counts and reports each one (#612)
                let _ = stream.send_keepalive();
                last_keepalive = Instant::now();
            }
        }

        let mut drained = false;
        while entered.is_none() {
            let Ok(packet) = connection.net_rx.try_recv() else { break };
            drained = true;
            // the spawn handlers match the player by name
            if let Some(character) = machine.character() {
                if connection.gs.player_name != character {
                    connection.gs.player_name = character.to_string();
                }
            }
            apply_packet(&mut connection.gs, &packet);
            record_login_liveness(&pregame.net_health, Instant::now());
            let actions = machine.packet(connection.link, packet.opcode, &packet.payload);
            entered = perform(actions, machine, &mut connection, pregame).await;
        }
        // publish the doors of the first zone entry, the final pass included (#1022)
        if drained || entered.is_some() {
            publish_doors(&connection.gs, &pregame.doors);
        }

        if let Some(character) = entered {
            pregame.session.publish(machine.snapshot());
            let stream = connection.stream.take().ok_or("zone entry finished without a connection")?;
            return Ok(Some(Entered {
                stream,
                net_rx: connection.net_rx,
                gs: connection.gs,
                character,
                credentials: machine.credentials(),
            }));
        }

        if connection.auth.as_ref().is_some_and(|hook| hook.is_finished()) {
            if let Some(hook) = connection.auth.take() {
                let ready = hook.await.unwrap_or_else(|e| Err(format!("the account setup failed: {e}")));
                let actions = machine.authenticated(ready);
                perform(actions, machine, &mut connection, pregame).await;
            }
        }

        if connection.stream.is_some() {
            // the guard drops before `machine.lost` runs, `perform` locks `net_health` again
            let drop_cause = pregame.net_health.lock().unwrap().session_drop;
            if let Some(cause) = drop_cause {
                let actions = machine.lost(&format!("the server ended the session ({cause:?})"));
                perform(actions, machine, &mut connection, pregame).await;
            }
        }

        // the request limit starts once the hook ends, a first asset sync downloads every set
        let pending = machine.snapshot().pending.filter(|_| connection.auth.is_none());
        match (pending, waiting) {
            (Some(command), Some((timed, since))) if command == timed => {
                let limit = match command {
                    "login" | "pick_world" | "enter" => CONNECT_TIMEOUT,
                    _ => REQUEST_TIMEOUT,
                };
                if since.elapsed() > limit {
                    let actions = machine.timeout();
                    perform(actions, machine, &mut connection, pregame).await;
                    waiting = None;
                }
            }
            (Some(command), _) => waiting = Some((command, Instant::now())),
            (None, _) => waiting = None,
        }

        let snapshot = machine.snapshot();
        if snapshot.phase != phase {
            phase = snapshot.phase;
            tracing::info!("EQ: session phase: {}", phase.name());
        }
        if snapshot.last_failure != failure {
            failure = snapshot.last_failure.clone();
            if let Some(reason) = &failure {
                tracing::warn!("EQ: {reason}");
            }
        }
        pregame.session.publish(snapshot.clone());
        // the op layer reads this clock to tell a live net thread from a stopped one
        pregame.net_health.lock().unwrap().last_tick = Instant::now();

        if *autopilot && snapshot.pending.is_none() {
            if machine.transient() && attempt < pregame.max_retries {
                attempt += 1;
                sleep(RETRY_DELAY).await;
                tracing::warn!("EQ: retry {}/{}", attempt, pregame.max_retries);
                machine.clear_failure();
            } else if !pregame.attended && next_command(&snapshot, &pregame.profile).is_none() {
                pregame.doors.lock().unwrap().clear();
                return Err(stall_reason(&snapshot, &pregame.profile));
            }
        }

        sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod liveness_stamp_tests {
    use super::record_login_liveness;
    use std::time::{Duration, Instant};

    /// Pins the #419 fix at the login call site: the handshake drain's liveness stamp must route
    /// through `record_app_packet` (the single canonical writer), which clears the wedge-streak clock
    /// `first_unanswered_probe_sent` in addition to bumping `last_packet`. We seed an outstanding
    /// streak (as if a probe were in flight), call the exact helper `enter_world` calls, and
    /// assert BOTH effects. Reverting `record_login_liveness`'s body to a raw
    /// `net_health.lock().unwrap().last_packet = now` write leaves the streak set → this goes RED,
    /// so a future revert of the fix cannot pass unnoticed (the defect the reviewer flagged).
    #[test]
    fn login_liveness_stamp_goes_through_canonical_recorder() {
        let base = Instant::now();
        let health = std::sync::Arc::new(std::sync::Mutex::new(eqoxide_ipc::NetHealth {
            last_datagram: base, last_packet: base, last_tick: base,
            last_probe_sent: Some(base), last_probe_reply: None,
            first_unanswered_probe_sent: Some(base),
            ..eqoxide_ipc::NetHealth::default()
        }));

        let stamp_at = base + Duration::from_secs(65);
        record_login_liveness(&health, stamp_at);

        let h = health.lock().unwrap();
        assert_eq!(h.last_packet, stamp_at, "the stamp must update last_packet");
        assert!(h.first_unanswered_probe_sent.is_none(),
            "the login liveness stamp must go through record_app_packet, which clears the wedge-streak \
             clock — a raw `last_packet = now` write would leave it set (the #419 seam)");
    }
}

#[cfg(test)]
mod login_door_publish_tests {
    use super::*;
    use crate::login::des_encrypt;
    use crate::protocol::*;
    use eqoxide_core::config::LoginConfig;

    /// Runs [`enter_world`] for `config` with no view.
    async fn run_pregame(config: LoginConfig, doors: DoorsShared) -> Result<(), String> {
        let pregame = Pregame {
            profile: Profile::from(&config),
            max_retries: 1,
            attended: false,
            net_health: Default::default(),
            controller: Default::default(),
            doors,
            session: Default::default(),
            camp: Default::default(),
            shutdown: Default::default(),
            auth: None,
        };
        enter_world(&pregame, &mut SessionMachine::new(), &mut true, Vec::new()).await.map(|_| ())
    }

    /// One RoF2 `OP_SpawnDoor` wire record. 100 bytes, NOT the 80-byte server struct — EQEmu's
    /// RoF2 patch re-serialises 1:1 into 100-byte records, and `apply_spawn_doors` strides by 100.
    /// Only the fields this test reads back are set; the rest stay zero.
    fn door_record(door_id: u8, name: &str) -> Vec<u8> {
        let mut r = vec![0u8; 100];
        r[..name.len()].copy_from_slice(name.as_bytes()); // name[32], NUL-padded
        r[60] = door_id;
        r[61] = 58; // opentype
        r
    }

    /// A datagram carrying one reliable application packet, framed exactly as the server frames it
    /// for a session that negotiated `crc_bytes = 0` and no encode passes (which is what the
    /// all-zero `OP_SessionResponse` body below negotiates):
    /// `[0x00, OP_PACKET, seq(BE u16), opcode(LE u16), payload…]`.
    fn reliable(seq: u16, opcode: u16, payload: &[u8]) -> Vec<u8> {
        let mut d = vec![0x00u8, OP_PACKET];
        d.extend_from_slice(&seq.to_be_bytes());
        d.extend_from_slice(&opcode.to_le_bytes());
        d.extend_from_slice(payload);
        d
    }

    /// #1022: a door applied during the login handshake reaches `doors_shared` while the handshake
    /// still runs. The fake server never completes the login, so the test observes the window
    /// before zone entry.
    #[tokio::test]
    async fn enter_world_publishes_doors_applied_during_the_login_handshake_1022() {
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();

        let doors: eqoxide_ipc::DoorsShared = Default::default();
        let doors_bg = doors.clone();

        let config = LoginConfig {
            has_server: true,
            login_host:     "127.0.0.1".to_string(),
            login_port:     port,
            world_port:     port,
            username:       "tester".to_string(),
            password:       "secret".to_string(),
            character_name: "Tester".to_string(),
            create:         None,
        };

        let handle = tokio::spawn(async move {
            let _ = run_pregame(config, doors_bg).await;
        });

        // 1. Answer the session handshake. `connect` re-sends OP_SessionRequest on its own retry
        //    cadence, so the first datagram to arrive is one of those; any of them will do.
        let mut buf = [0u8; 4096];
        let (_n, client_addr) = tokio::time::timeout(
            Duration::from_secs(10), server.recv_from(&mut buf),
        ).await.expect("no OP_SessionRequest from enter_world within 10s").unwrap();

        let mut session_response = vec![0x00u8, OP_SESSION_RESPONSE];
        session_response.extend_from_slice(&[0u8; 15]); // crc_bytes = 0, both encode passes NONE
        server.send_to(&session_response, client_addr).await.unwrap();

        // 2. Deliver one door record on the very first reliable sequence, exactly as EQEmu does
        //    during the connect phase, and let the drain apply it.
        server.send_to(&reliable(0, OP_SPAWN_DOOR, &door_record(66, "CRATEB")), client_addr)
              .await.unwrap();

        // 3. Observe the PUBLISHED roster from outside, while `enter_world` is still running.
        //    The login times out after 120s and this test never lets it get near that; the
        //    budget below is what fails, promptly, if nothing publishes.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            {
                let published = doors.lock().unwrap();
                if let Some(d) = published.first() {
                    assert_eq!(d.door_id, 66);
                    assert_eq!(d.name, "CRATEB");
                    assert_eq!(published.len(), 1);
                    break;
                }
            }
            assert!(std::time::Instant::now() < deadline,
                "an OP_SpawnDoor applied during the LOGIN handshake was never published to \
                 `doors_shared` — GET /v1/observe/doors serves that slot verbatim, so it answers a \
                 fresh, well-formed, confident `[]` for a zone whose doors this client has already \
                 parsed into `gs.world.doors`, indistinguishable from a genuinely doorless zone, \
                 and POST /v1/interact/click_door answers the empty-roster 404 for a door it knows \
                 about (#1022)");
            sleep(Duration::from_millis(10)).await;
        }

        handle.abort();
    }

    /// #1022: a failed login leaves no door roster published. The roster is polled to non-empty
    /// before the rejection, so the clear is observed rather than assumed.
    #[tokio::test]
    async fn enter_world_clears_the_roster_it_published_when_the_attempt_fails_1022() {
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();

        let doors: eqoxide_ipc::DoorsShared = Default::default();
        let doors_bg = doors.clone();

        let config = LoginConfig {
            has_server: true,
            login_host:     "127.0.0.1".to_string(),
            login_port:     port,
            world_port:     port,
            username:       "tester".to_string(),
            password:       "secret".to_string(),
            character_name: "Tester".to_string(),
            create:         None,
        };

        let handle = tokio::spawn(async move {
            run_pregame(config, doors_bg).await.err()
        });

        let mut buf = [0u8; 4096];
        let (_n, client_addr) = tokio::time::timeout(
            Duration::from_secs(10), server.recv_from(&mut buf),
        ).await.expect("no OP_SessionRequest from enter_world within 10s").unwrap();

        let mut session_response = vec![0x00u8, OP_SESSION_RESPONSE];
        session_response.extend_from_slice(&[0u8; 15]);
        server.send_to(&session_response, client_addr).await.unwrap();
        server.send_to(&reliable(0, OP_SPAWN_DOOR, &door_record(66, "CRATEB")), client_addr)
              .await.unwrap();

        // PREMISE, observed: the roster really did get published before the failure.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while doors.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < deadline,
                "the door never reached `doors_shared`, so this test's premise — that a FAILING \
                 attempt had something published to leave behind — was never established (#1022)");
            sleep(Duration::from_millis(10)).await;
        }

        // Now reject the credentials: 10-byte LoginBaseMessage + DES(plain) with plain[0] == 0.
        let mut rejected = vec![0u8; 10];
        rejected.extend_from_slice(&des_encrypt(&[0u8; 32]));
        server.send_to(&reliable(1, OP_LOGIN_ACCEPTED, &rejected), client_addr).await.unwrap();

        let err = tokio::time::timeout(Duration::from_secs(10), handle)
            .await.expect("enter_world did not return within 10s of the credential rejection")
            .unwrap();
        assert_eq!(err.as_deref(), Some("Login credentials rejected"),
            "the attempt must fail for the reason this test drives, not some other one");

        assert!(doors.lock().unwrap().is_empty(),
            "a FAILED login attempt left the door roster it had published standing — GET \
             /v1/observe/doors then serves a partial, well-formed roster of a zone this client \
             never entered, and POST /v1/interact/click_door resolves its ids, for the whole \
             backoff and the entire next attempt (#1022; the #1016 review B4 shape on this path)");
    }
}

#[cfg(test)]
mod view_tests {
    use super::*;

    /// Runs the session of a new launch up to the first character in the world.
    async fn first_entry(pregame: Pregame) -> Result<Option<Entered>, String> {
        enter_world(&pregame, &mut SessionMachine::new(), &mut true, Vec::new()).await
    }
    use crate::protocol::{OP_SESSION_REQUEST, OP_SESSION_RESPONSE};
    use eqoxide_core::session::{ServerTarget, SessionCommand};

    fn pregame(login_port: u16, password: Option<&str>, attended: bool, session: SessionSlots) -> Pregame {
        let server = ServerTarget { login_host: "127.0.0.1".into(), login_port, ..Default::default() };
        let profile = Profile {
            server: Some(server),
            username: Some("tester".into()),
            password: password.map(Secret::new),
            character: Some("Tester".into()),
            create: None,
        };
        Pregame {
            profile,
            max_retries: 1,
            attended,
            net_health: Default::default(),
            controller: Default::default(),
            doors: Default::default(),
            session,
            camp: Default::default(),
            shutdown: Default::default(),
            auth: None,
        }
    }

    #[tokio::test]
    async fn a_desktop_camp_outside_the_world_shuts_the_client_down() {
        let pregame = pregame(9, None, true, SessionSlots::default());
        let shutdown = pregame.shutdown.clone();
        *pregame.camp.lock().unwrap() = Some(CampCmd::Toggle(CampTarget::Desktop));
        let entered = tokio::time::timeout(Duration::from_secs(5), first_entry(pregame)).await;
        assert!(matches!(entered, Ok(Ok(None))));
        assert!(shutdown.load(Ordering::Relaxed));
    }

    #[tokio::test]
    async fn a_character_select_camp_outside_the_world_is_dropped() {
        let pregame = pregame(9, None, true, SessionSlots::default());
        let (camp, shutdown) = (pregame.camp.clone(), pregame.shutdown.clone());
        *camp.lock().unwrap() = Some(CampCmd::Start(CampTarget::CharacterSelect));
        let entered = tokio::time::timeout(Duration::from_millis(200), first_entry(pregame)).await;
        assert!(entered.is_err(), "the session still waits for a command");
        assert_eq!(*camp.lock().unwrap(), None);
        assert!(!shutdown.load(Ordering::Relaxed));
    }

    async fn until(session: &SessionSlots, ready: impl Fn(&eqoxide_core::session::SessionSnapshot) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready(&session.snapshot()) {
            assert!(Instant::now() < deadline, "the session stayed at {:?}", session.snapshot());
            sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn a_stalled_session_without_a_view_ends_with_the_reason() {
        let ended = first_entry(pregame(1, None, false, Default::default())).await;
        assert_eq!(ended.err().as_deref(), Some("the config has no username and password"));
    }

    #[tokio::test]
    async fn a_stalled_session_with_a_view_waits_at_login() {
        let session = SessionSlots::default();
        let handle = tokio::spawn({
            let pregame = pregame(1, None, true, session.clone());
            async move { first_entry(pregame).await.map(|_| ()) }
        });
        until(&session, |s| s.phase == SessionPhase::Login).await;
        sleep(Duration::from_millis(100)).await;
        assert!(!handle.is_finished());
        handle.abort();
    }

    #[tokio::test]
    async fn a_failed_auth_hook_ends_the_login_with_its_reason() {
        use crate::protocol::{OP_CHAT_MESSAGE, OP_LOGIN_ACCEPTED, OP_PACKET};
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut plain = [0u8; 32];
            plain[0] = 1;
            let mut accepted = vec![0u8; 10];
            accepted.extend(crate::login::des_encrypt(&plain));
            let mut buf = [0u8; 4096];
            while let Ok((n, client)) = server.recv_from(&mut buf).await {
                if n < 2 || buf[1] != OP_SESSION_REQUEST {
                    continue;
                }
                let mut response = vec![0u8, OP_SESSION_RESPONSE];
                response.extend_from_slice(&[0u8; 15]);
                server.send_to(&response, client).await.unwrap();
                for (seq, opcode, payload) in [(0u16, OP_CHAT_MESSAGE, &[][..]), (1, OP_LOGIN_ACCEPTED, &accepted)] {
                    let mut datagram = vec![0u8, OP_PACKET];
                    datagram.extend_from_slice(&seq.to_be_bytes());
                    datagram.extend_from_slice(&opcode.to_le_bytes());
                    datagram.extend_from_slice(payload);
                    server.send_to(&datagram, client).await.unwrap();
                }
            }
        });

        let auth: AuthHook = std::sync::Arc::new(|_, username, password| {
            Err(format!("no assets for {username} with {}", password.expose()))
        });
        let pregame = Pregame { auth: Some(auth), ..pregame(port, Some("secret"), false, Default::default()) };
        let ended = tokio::time::timeout(Duration::from_secs(10), first_entry(pregame)).await.unwrap();
        let reason = ended.err().unwrap();
        assert!(reason.contains("no assets for tester with secret"), "{reason}");
    }

    /// A `Disconnect` from a view must not be answered by a new login from the profile.
    #[tokio::test]
    async fn a_view_command_takes_over_from_the_profile() {
        let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok((n, client)) = server.recv_from(&mut buf).await {
                if n >= 2 && buf[1] == OP_SESSION_REQUEST {
                    let mut response = vec![0u8, OP_SESSION_RESPONSE];
                    response.extend_from_slice(&[0u8; 15]);
                    server.send_to(&response, client).await.unwrap();
                }
            }
        });

        let session = SessionSlots::default();
        let handle = tokio::spawn({
            let pregame = pregame(port, Some("secret"), true, session.clone());
            async move { first_entry(pregame).await.map(|_| ()) }
        });
        until(&session, |s| s.pending == Some("login")).await;
        session.submit(SessionCommand::Disconnect).unwrap();
        until(&session, |s| s.pending.is_none()).await;
        sleep(Duration::from_millis(200)).await;
        assert_eq!(session.snapshot().pending, None);
        handle.abort();
    }
}

#[cfg(test)]
mod leave_world_tests {
    use super::*;
    use eqoxide_core::session::{Secret, SessionCommand};

    #[test]
    fn an_attended_client_logs_in_again_after_a_drop() {
        let session = SessionSlots::default();
        let mut machine = SessionMachine::new();
        let server = ServerTarget { name: "home".into(), ..Default::default() };
        machine.command(SessionCommand::SelectServer(server));
        let camp_until: eqoxide_ipc::CampUntil = Default::default();
        *camp_until.lock().unwrap() = Some(std::time::Instant::now());

        let next = after_gameplay(
            GameplayEnd::SessionDropped, true, &mut machine, &session, &slots(), &camp_until, &Default::default(),
        );
        assert!(next.is_some_and(|actions| actions.is_empty()));
        assert!(camp_until.lock().unwrap().is_none());
        let view = session.snapshot();
        assert_eq!(view.phase, SessionPhase::Login);
        assert!(view.last_failure.as_deref().is_some_and(|reason| reason.contains("ended the session")));
        let login = SessionCommand::Login { username: "bob".into(), password: Secret::new("pw") };
        assert!(!machine.command(login).is_empty());

        let next = after_gameplay(
            GameplayEnd::SessionDropped, false, &mut machine, &session, &slots(), &camp_until, &Default::default(),
        );
        assert!(next.is_none(), "a client with no view and no agent stops");
    }

    #[test]
    fn a_server_drop_is_published_to_the_session() {
        let mut machine = super::SessionMachine::new();
        let session = eqoxide_ipc::SessionSlots::default();
        session.publish(eqoxide_core::session::SessionSnapshot {
            phase: eqoxide_core::session::SessionPhase::InWorld,
            ..Default::default()
        });
        super::publish_drop(&mut machine, &session);
        let view = session.snapshot();
        assert_ne!(view.phase, eqoxide_core::session::SessionPhase::InWorld);
        assert_eq!(view.last_failure.as_deref(), Some("the server ended the session"));
    }

    fn slots() -> ActionLoopSlots {
        ActionLoopSlots {
            world: Default::default(),
            quest: Default::default(),
            group_slots: Default::default(),
            command: Default::default(),
            social: Default::default(),
            merchant_slots: Default::default(),
            inventory_slots: Default::default(),
            interact: Default::default(),
            chat: Default::default(),
            controller: Default::default(),
            guild_slots: Default::default(),
            collision: Default::default(),
            maps_dir: Default::default(),
        }
    }

    #[test]
    fn leaving_the_world_forgets_the_position_of_the_character() {
        let slots = slots();
        {
            let mut view = slots.controller.controller_view.lock().unwrap();
            view.pos = [10.0, 20.0, 30.0];
            view.initialized = true;
        }
        *slots.controller.pos_correction.lock().unwrap() = Some([1.0; 3]);
        leave_world(&slots, &Default::default());
        let view = slots.controller.controller_view.lock().unwrap();
        assert!(!view.initialized);
        assert_eq!(view.pos, [0.0; 3]);
        assert!(slots.controller.pos_correction.lock().unwrap().is_none());
    }

    #[test]
    fn leaving_the_world_restarts_the_game_event_cursor() {
        let slots = slots();
        *slots.chat.game_event_cursor.lock().unwrap() = 40;
        leave_world(&slots, &Default::default());
        assert_eq!(*slots.chat.game_event_cursor.lock().unwrap(), 0);
    }

    #[test]
    fn leaving_the_world_drops_the_queued_commands() {
        let slots = slots();
        assert!(slots.command.request_target(7));
        leave_world(&slots, &Default::default());
        assert_eq!(slots.command.take_target(), None);
    }

    #[test]
    fn entering_the_world_drops_commands_queued_outside_the_world() {
        let slots = slots();
        assert!(slots.command.request_target(7));
        let _action_loop = enter_game(&slots);
        assert_eq!(slots.command.take_target(), None);
    }
}
