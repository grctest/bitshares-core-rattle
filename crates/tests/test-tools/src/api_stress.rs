//! Port of `tests/intense/api_stress.py`.
//!
//! The Python script opens 200 forked websocket clients against a node at
//! `ws://localhost:8090/`, each sending random `get_objects` /
//! `subscribe_to_objects` / `get_full_accounts` calls for 60 seconds, then
//! kills them (SIGTERM, a two-second grace, SIGKILL).
//!
//! A Rattle test cannot fork processes or open websockets to a live node, so
//! the stress loop is `#[ignore]`d. What is ported and tested is the JSON-RPC
//! message construction, which is the script's actual client behavior: the
//! three subscription calls and the randomized account peeks.

/// `ws://localhost:8090/`.
pub const WEBSOCKET_URL: &str = "ws://localhost:8090/";
/// `while len(child_procs) < 200`.
pub const INSTANCES: usize = 200;
/// `time.sleep(60)`.
pub const STRESS_SECONDS: u64 = 60;
/// `time.sleep(2)` between SIGTERM and SIGKILL.
pub const KILL_GRACE_SECONDS: u64 = 2;
/// `rand.randrange(0, 90000)`.
pub const ACCOUNT_ID_RANGE: u32 = 90_000;

/// The first three calls the script sends, exactly as `json.dumps` writes
/// them: `[id, method, params]` with Python's default `", "` and `": "`
/// separators.
///
/// ```python
/// gpo_get  = {"id":1, "method":"call", "params":[0, "get_objects", ["2.0.0"]]}
/// dgpo_sub = {"id":2, "method":"call", "params":[0, "subscribe_to_objects", [111, ["2.1.0"]]]}
/// acct_sub = {"id":3, "method":"call", "params":[0, "get_full_accounts", [222, ["1.2."+str(my_account_id)], True]]}
/// ```
pub fn subscription_messages(my_account_id: u32) -> Vec<String> {
    vec![
        r#"{"id": 1, "method": "call", "params": [0, "get_objects", ["2.0.0"]]}"#.to_string(),
        r#"{"id": 2, "method": "call", "params": [0, "subscribe_to_objects", [111, ["2.1.0"]]]}"#
            .to_string(),
        format!(
            r#"{{"id": 3, "method": "call", "params": [0, "get_full_accounts", [222, ["1.2.{my_account_id}"], true]]}}"#
        ),
    ]
}

/// One `peek_random_account` call:
///
/// ```python
/// acct_peek = {"id" : next_call_id, "method" : "call", "params":
///    [0, "get_objects", [["1.2."+str(peek_account_id)], True]]}
/// ```
pub fn peek_message(call_id: u64, account_id: u32) -> String {
    format!(
        r#"{{"id": {call_id}, "method": "call", "params": [0, "get_objects", [["1.2.{account_id}"], true]]}}"#
    )
}

/// The stress test itself, as an ignored placeholder.
#[test]
#[ignore = "needs a running node at ws://localhost:8090/, 200 forked processes and websockets; the harness cannot fork or open a live websocket"]
fn api_stress() {
    // The script, for reference:
    //
    //   ws = websockets.connect('ws://localhost:8090/')
    //   my_account_id = rand.randrange(0, 90000)
    //   send gpo_get, dgpo_sub, acct_sub
    //   next_call_id = 4
    //   peek_random_account(): schedule another peek in 0..3 s, send
    //       get_objects for a random 1.2.<id> with the next call id
    //   while True: result = ws.recv(); if result is None: break
    //
    //   while len(child_procs) < 200:
    //       pid = os.fork(); if pid == 0: run mainloop(); break
    //       else: child_procs.append(pid)
    //   time.sleep(60)
    //   for pid in child_procs: os.kill(pid, signal.SIGTERM)
    //   time.sleep(2)
    //   for pid in child_procs: os.kill(pid, signal.SIGKILL)
    //
    // There are no assertions in the script: it is a load test, judged by the
    // node staying up. `subscription_messages` and `peek_message` port the
    // messages it sends.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_messages_match_the_stress_script() {
        let messages = subscription_messages(12345);
        assert_eq!(messages.len(), 3);
        assert_eq!(
            messages[0],
            r#"{"id": 1, "method": "call", "params": [0, "get_objects", ["2.0.0"]]}"#
        );
        assert_eq!(
            messages[1],
            r#"{"id": 2, "method": "call", "params": [0, "subscribe_to_objects", [111, ["2.1.0"]]]}"#
        );
        assert_eq!(
            messages[2],
            r#"{"id": 3, "method": "call", "params": [0, "get_full_accounts", [222, ["1.2.12345"], true]]}"#
        );
    }

    #[test]
    fn peek_messages_use_the_increasing_call_id() {
        assert_eq!(
            peek_message(4, 999),
            r#"{"id": 4, "method": "call", "params": [0, "get_objects", [["1.2.999"], true]]}"#
        );
        assert_eq!(
            peek_message(5, 0),
            r#"{"id": 5, "method": "call", "params": [0, "get_objects", [["1.2.0"], true]]}"#
        );
        // The script's account ids are `randrange(0, 90000)`.
        assert_eq!(ACCOUNT_ID_RANGE, 90_000);
    }
}
