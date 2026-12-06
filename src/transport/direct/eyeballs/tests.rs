use std::sync::{Arc, Mutex};

use tokio::time::Instant;

use super::*;

const V4_A: &str = "192.0.2.1:22";
const V4_B: &str = "192.0.2.2:22";
const V6_A: &str = "[2001:db8::1]:22";
const V6_B: &str = "[fe80::1]:22";

fn addr(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

/// What a fake address does when connected to.
#[derive(Clone, Copy)]
enum Answer {
    /// Never answers, as a route that drops the SYN.
    Never,
    /// Refuses after this long.
    Refuses(Duration),
    /// Connects after this long.
    Connects(Duration),
}

/// A fake connection attempt, giving the address it reached.
type Attempt = std::pin::Pin<Box<dyn Future<Output = io::Result<SocketAddr>> + Send>>;

/// When each attempt started, from the fake's making.
type Starts = Arc<Mutex<Vec<(SocketAddr, Duration)>>>;

/// A connector whose addresses answer as `answers` says, recording when each attempt started.
fn fake(answers: &[(&str, Answer)]) -> (impl Fn(SocketAddr) -> Attempt + use<>, Starts) {
    let answers: Vec<(SocketAddr, Answer)> = answers
        .iter()
        .map(|(a, answer)| (addr(a), *answer))
        .collect();
    let started = Instant::now();
    let starts = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&starts);
    let connect = move |address: SocketAddr| {
        recorded.lock().unwrap().push((address, started.elapsed()));
        let answer = answers
            .iter()
            .find(|(a, _)| *a == address)
            .expect("a known address")
            .1;
        Box::pin(async move {
            match answer {
                Answer::Never => std::future::pending().await,
                Answer::Refuses(after) => {
                    tokio::time::sleep(after).await;
                    Err(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        address.to_string(),
                    ))
                }
                Answer::Connects(after) => {
                    tokio::time::sleep(after).await;
                    Ok(address)
                }
            }
        }) as Attempt
    };
    (connect, starts)
}

#[test]
fn families_alternate_from_the_first_ones() {
    let ordered = interleave(vec![addr(V6_A), addr(V6_B), addr(V4_A), addr(V4_B)]);
    assert_eq!(
        ordered,
        vec![addr(V6_A), addr(V4_A), addr(V6_B), addr(V4_B)]
    );
    let ordered = interleave(vec![addr(V4_A), addr(V4_B), addr(V6_A)]);
    assert_eq!(ordered, vec![addr(V4_A), addr(V6_A), addr(V4_B)]);
    assert_eq!(
        interleave(vec![addr(V4_A), addr(V4_B)]),
        vec![addr(V4_A), addr(V4_B)]
    );
    assert_eq!(interleave(Vec::new()), Vec::<SocketAddr>::new());
}

#[tokio::test(start_paused = true)]
async fn an_address_that_never_answers_costs_one_stagger() {
    let (connect, starts) = fake(&[
        (V6_B, Answer::Never),
        (V4_A, Answer::Connects(Duration::from_millis(5))),
    ]);
    let started = Instant::now();
    let reached = race(vec![addr(V6_B), addr(V4_A)], STAGGER, connect)
        .await
        .unwrap();
    assert_eq!(reached, addr(V4_A));
    assert_eq!(started.elapsed(), STAGGER + Duration::from_millis(5));
    assert_eq!(
        *starts.lock().unwrap(),
        vec![(addr(V6_B), Duration::ZERO), (addr(V4_A), STAGGER)]
    );
}

#[tokio::test(start_paused = true)]
async fn a_refusal_starts_the_next_address_at_once() {
    let (connect, starts) = fake(&[
        (V6_A, Answer::Refuses(Duration::from_millis(10))),
        (V4_A, Answer::Connects(Duration::from_millis(5))),
    ]);
    let reached = race(vec![addr(V6_A), addr(V4_A)], STAGGER, connect)
        .await
        .unwrap();
    assert_eq!(reached, addr(V4_A));
    assert_eq!(
        *starts.lock().unwrap(),
        vec![
            (addr(V6_A), Duration::ZERO),
            (addr(V4_A), Duration::from_millis(10))
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn the_first_to_connect_wins_even_if_started_later() {
    let (connect, _) = fake(&[
        (V6_A, Answer::Connects(Duration::from_secs(2))),
        (V4_A, Answer::Connects(Duration::from_millis(5))),
    ]);
    let reached = race(vec![addr(V6_A), addr(V4_A)], STAGGER, connect)
        .await
        .unwrap();
    assert_eq!(reached, addr(V4_A));
}

#[tokio::test(start_paused = true)]
async fn a_single_address_is_waited_for() {
    let (connect, _) = fake(&[(V4_A, Answer::Connects(Duration::from_secs(3)))]);
    let started = Instant::now();
    assert_eq!(
        race(vec![addr(V4_A)], STAGGER, connect).await.unwrap(),
        addr(V4_A)
    );
    assert_eq!(started.elapsed(), Duration::from_secs(3));
}

#[tokio::test(start_paused = true)]
async fn with_none_reached_the_last_failure_is_given() {
    let (connect, _) = fake(&[
        (V6_A, Answer::Refuses(Duration::from_millis(1))),
        (V4_A, Answer::Refuses(Duration::from_millis(2))),
    ]);
    let error = race(vec![addr(V6_A), addr(V4_A)], STAGGER, connect)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
    assert_eq!(error.to_string(), V4_A);
}

#[tokio::test(start_paused = true)]
async fn addresses_that_never_answer_leave_the_limit_to_the_caller() {
    let (connect, starts) = fake(&[(V6_A, Answer::Never), (V4_A, Answer::Never)]);
    let raced = tokio::time::timeout(
        Duration::from_secs(15),
        race(vec![addr(V6_A), addr(V4_A)], STAGGER, connect),
    )
    .await;
    assert!(raced.is_err(), "it gives up only at the caller's limit");
    assert_eq!(starts.lock().unwrap().len(), 2, "each address tried once");
}

#[tokio::test(start_paused = true)]
async fn a_name_without_addresses_is_not_found() {
    let (connect, _) = fake(&[]);
    let error = race(Vec::new(), STAGGER, connect).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

#[tokio::test]
async fn a_real_name_and_port_connect() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // `localhost` may give `::1` first, where nothing listens: refused, so 127.0.0.1 is tried at once.
    let stream = connect("localhost", port).await.unwrap();
    assert_eq!(stream.peer_addr().unwrap().port(), port);
}
