//! `main`: the seed loop, the 200-probe cap and the graph file.
//!
//! The C++ `main` mixes argument parsing, the probe driver and the dot-graph
//! tail. The port separates them:
//!
//! - [`parse_args`]: the `argc < 3` usage check and the chain id;
//! - [`resolve_seeds`]: `fc::resolve` over every seed argument;
//! - [`drive`]: the `while (!nodes_to_visit.empty() || !probes.empty())`
//!   loop, generic over [`Probe`] so tests can script the outcomes;
//! - [`run`]: the real program, which builds [`PeerProbe`]s and writes
//!   `network_graph.dot`.
//!
//! `run` returns a [`RunOutput`] with the captured streams, like the other
//! migrated tools. The `ilog` progress lines go to standard error; the C++
//! logger's timestamps and level decorations are not reproduced.

use std::path::PathBuf;

use fc_base::time::TimePointSec;
use net_core::core_messages::{AddressInfo, FirewalledState, NodeId, PeerConnectionDirection};
use platform_crypto::ecc::PrivateKey;
use platform_net::ip::Endpoint;
use platform_os::filesystem::{create_directories, temp_directory_path};
use protocol::types::hash_types::{ChainIdType, Sha256};

use crate::book::AddressBook;
use crate::endpoint::resolve_endpoint_arg;
use crate::error::MapperError;
use crate::probe::{PeerProbe, Probe, ProbeStatus};
use crate::queue::NodeQueue;

/// The C++ `argc < 3` usage line, with `argv[0]`.
pub const USAGE_SUFFIX: &str = " <chain-id> <seed-addr> [<seed-addr> ...]\n";

/// `max_concurrent_probes` in the C++.
pub const MAX_CONCURRENT_PROBES: usize = 200;

/// The C++ `five` seconds between rounds when nothing finished.
pub const FIVE_SECONDS: u64 = 5;

/// What a `main` would have written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOutput {
    /// The value `main` returns.
    pub exit_code: i32,
    /// Everything written to `std::cout`.
    pub stdout: String,
    /// Everything written to `std::cerr`.
    pub stderr: String,
}

impl RunOutput {
    /// Append text to the captured standard output.
    pub fn print_stdout(&mut self, text: impl AsRef<str>) {
        self.stdout.push_str(text.as_ref());
    }

    /// Append text to the captured standard error.
    pub fn print_stderr(&mut self, text: impl AsRef<str>) {
        self.stderr.push_str(text.as_ref());
    }
}

/// The parsed command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapperOptions {
    /// `chain_id_type(argv[1])`.
    pub chain_id: ChainIdType,
    /// The seed address arguments, `argv[2..]`.
    pub seeds: Vec<String>,
}

/// The driver's running counters, the C++ `ilog` arguments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DriverStats {
    /// `address_info_by_node_id.size()`.
    pub total: usize,
    /// `nodes_already_visited.size()`.
    pub tried: usize,
    /// `node_id_by_endpoint.size()`.
    pub reachable: usize,
    /// `probes.size()`.
    pub trying: usize,
    /// `nodes_to_visit.size()`.
    pub todo: usize,
}

/// `argc`/`argv` parsing.
pub fn parse_args(args: &[String]) -> Result<MapperOptions, MapperError> {
    if args.len() < 3 {
        return Err(MapperError::Usage);
    }
    let chain_id =
        Sha256::from_hex(&args[1]).map_err(|_| MapperError::BadChainId(args[1].clone()))?;
    Ok(MapperOptions {
        chain_id,
        seeds: args[2..].to_vec(),
    })
}

/// The usage line that the C++ writes to standard error.
pub fn usage(program: &str) -> String {
    format!("Usage: {program}{USAGE_SUFFIX}")
}

/// Resolve every seed argument, in order.
pub fn resolve_seeds(seeds: &[String]) -> Result<Vec<Endpoint>, MapperError> {
    let mut endpoints = Vec::new();
    for seed in seeds {
        endpoints.extend(resolve_endpoint_arg(seed)?);
    }
    Ok(endpoints)
}

/// The temp folder: `fc::temp_directory_path() / ("network_map_" + chain_id)`.
pub fn data_dir(chain_id: &ChainIdType) -> PathBuf {
    temp_directory_path().join(format!("network_map_{chain_id}"))
}

/// Drive probes until the queue and the probes are empty.
///
/// `make_probe` creates and starts a probe for an endpoint; `sleep` is called
/// when a whole round made no progress (the C++ `fc::usleep(5s)`); `on_stats`
/// receives the counters after each round. `max_rounds` bounds the loop so a
/// stuck probe cannot spin forever (the C++ relies on the timeout handler).
#[allow(clippy::too_many_arguments)]
pub fn drive<P: Probe>(
    probes: &mut Vec<P>,
    nodes: &mut NodeQueue,
    book: &mut AddressBook,
    my_node_id: NodeId,
    max_concurrent: usize,
    max_rounds: Option<usize>,
    mut make_probe: impl FnMut(Endpoint) -> P,
    mut sleep: impl FnMut(),
    mut on_stats: impl FnMut(&DriverStats),
) -> DriverStats {
    let mut rounds = 0usize;
    while !nodes.is_empty() || !probes.is_empty() {
        if let Some(limit) = max_rounds {
            if rounds >= limit {
                break;
            }
        }
        rounds += 1;

        while !nodes.is_empty() && probes.len() < max_concurrent {
            let remote = match nodes.pop() {
                Some(remote) => remote,
                None => break,
            };
            probes.push(make_probe(remote));
        }

        if probes.is_empty() {
            continue;
        }

        let before = probes.len();
        let mut running = Vec::new();
        for mut probe in probes.drain(..) {
            match probe.poll() {
                ProbeStatus::Running => running.push(probe),
                ProbeStatus::Complete => {
                    let node_id = probe.node_id();
                    let remote = probe.remote();
                    let peers = probe.peers();
                    book.update_by_probe(node_id, remote, &peers);
                    for info in &peers {
                        book.update_by_address_info(info, my_node_id, nodes);
                    }
                }
                ProbeStatus::Failed(_) => {}
            }
        }
        let no_progress = running.len() == before;
        *probes = running;

        if no_progress {
            sleep();
        }

        let stats = DriverStats {
            total: book.address_info_by_node_id.len(),
            tried: nodes.visited_len(),
            reachable: book.node_id_by_endpoint.len(),
            trying: probes.len(),
            todo: nodes.len(),
        };
        on_stats(&stats);
    }
    DriverStats {
        total: book.address_info_by_node_id.len(),
        tried: nodes.visited_len(),
        reachable: book.node_id_by_endpoint.len(),
        trying: probes.len(),
        todo: nodes.len(),
    }
}

/// Generate a node key from the OS random device.
pub fn generate_node_key() -> Result<PrivateKey, MapperError> {
    use std::io::Read;
    let mut file = std::fs::File::open("/dev/urandom")?;
    loop {
        let mut bytes = [0u8; 32];
        file.read_exact(&mut bytes)?;
        if let Some(key) = PrivateKey::from_bytes(&bytes) {
            return Ok(key);
        }
    }
}

/// `node_id_t(my_public_key)`.
pub fn node_id_of(key: &PrivateKey) -> NodeId {
    NodeId::new(key.get_public_key().serialize())
}

/// The real program: drive [`PeerProbe`]s and write the dot graph.
///
/// The seed list is resolved first; an empty resolution is an error because
/// the C++ `nodes_to_visit.front()` would be undefined.
pub fn run(args: &[String]) -> Result<RunOutput, MapperError> {
    let mut output = RunOutput::default();
    let options = match parse_args(args) {
        Ok(options) => options,
        Err(error) => {
            if matches!(error, MapperError::Usage) {
                let program = args.first().map(String::as_str).unwrap_or("network_mapper");
                output.print_stderr(usage(program));
                output.exit_code = 1;
                return Ok(output);
            }
            return Err(error);
        }
    };

    let seeds = resolve_seeds(&options.seeds)?;
    let mut nodes = NodeQueue::new();
    for endpoint in &seeds {
        nodes.enqueue(*endpoint);
    }
    if nodes.is_empty() {
        return Err(MapperError::NoSeeds);
    }
    let seed_node1 = *nodes.iter().next().unwrap_or(&seeds[0]);

    let dir = data_dir(&options.chain_id);
    create_directories(&dir)?;

    let my_node_key = generate_node_key()?;
    let my_node_id = node_id_of(&my_node_key);
    let chain_id = options.chain_id;

    let mut book = AddressBook::new();
    let mut probes: Vec<PeerProbe> = Vec::new();
    let stats = drive(
        &mut probes,
        &mut nodes,
        &mut book,
        my_node_id,
        MAX_CONCURRENT_PROBES,
        None,
        |remote| {
            let mut probe = PeerProbe::new(remote, my_node_id, my_node_key, chain_id);
            if let Err(error) = probe.start() {
                probe.state().borrow_mut().error = Some(error);
            }
            probe
        },
        || std::thread::sleep(std::time::Duration::from_secs(FIVE_SECONDS)),
        |stats| {
            output.print_stderr(format!(
                "{} nodes detected, {} endpoints tried, {} reachable, {} trying, {} to do\n",
                stats.total, stats.tried, stats.reachable, stats.trying, stats.todo
            ));
        },
    );

    output.print_stderr(format!(
        "{} nodes, {} reachable\n",
        stats.total, stats.reachable
    ));

    let dot = book.render_dot(seed_node1, my_node_id);
    std::fs::write(dir.join("network_graph.dot"), dot)?;

    output.exit_code = 0;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::time::Microseconds;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn endpoint(text: &str) -> Endpoint {
        Endpoint::from_string(text).unwrap()
    }

    fn node_id(byte: u8) -> NodeId {
        NodeId::new([byte; 33])
    }

    fn address_info(endpoint_text: &str, id: u8) -> AddressInfo {
        AddressInfo::new(
            endpoint(endpoint_text),
            TimePointSec::default(),
            Microseconds::default(),
            node_id(id),
            PeerConnectionDirection::Outbound,
            FirewalledState::Unknown,
        )
    }

    #[test]
    fn too_few_arguments_is_usage() {
        assert!(matches!(parse_args(&args(&["mapper"])), Err(MapperError::Usage)));
        assert!(matches!(
            parse_args(&args(&["mapper", "abc"])),
            Err(MapperError::Usage)
        ));
    }

    #[test]
    fn the_chain_id_is_hex() {
        let options = parse_args(&args(&[
            "mapper",
            "4018d7844c78f6a6c41c6a552b898022310fc5dec06da467ee7905a8dad512c8",
            "1.2.3.4:5",
        ]))
        .unwrap();
        assert_eq!(options.seeds, vec!["1.2.3.4:5".to_string()]);
        assert!(parse_args(&args(&["mapper", "zz", "1.2.3.4:5"])).is_err());
    }

    #[test]
    fn seeds_resolve_in_order() {
        let endpoints = resolve_seeds(&args(&["127.0.0.1:1", "127.0.0.1:2"])).unwrap();
        assert_eq!(endpoints, vec![endpoint("127.0.0.1:1"), endpoint("127.0.0.1:2")]);
    }

    /// A probe with a scripted outcome.
    struct FakeProbe {
        remote: Endpoint,
        node: NodeId,
        peers: Vec<AddressInfo>,
        status: ProbeStatus,
    }

    impl Probe for FakeProbe {
        fn start(&mut self) -> Result<(), String> {
            Ok(())
        }

        fn poll(&mut self) -> ProbeStatus {
            self.status.clone()
        }

        fn remote(&self) -> Endpoint {
            self.remote
        }

        fn node_id(&self) -> NodeId {
            self.node
        }

        fn peers(&self) -> Vec<AddressInfo> {
            self.peers.clone()
        }

        fn close(&mut self) {}
    }

    #[test]
    fn a_completed_probe_updates_the_book_and_queues_its_peers() {
        let mut nodes = NodeQueue::new();
        nodes.enqueue(endpoint("1.1.1.1:1"));
        let mut book = AddressBook::new();
        let my_node_id = node_id(99);
        let mut probes = Vec::new();

        let stats = drive(
            &mut probes,
            &mut nodes,
            &mut book,
            my_node_id,
            MAX_CONCURRENT_PROBES,
            Some(10),
            |remote| {
                if remote == endpoint("1.1.1.1:1") {
                    FakeProbe {
                        remote,
                        node: node_id(1),
                        peers: vec![address_info("2.2.2.2:2", 2)],
                        status: ProbeStatus::Complete,
                    }
                } else {
                    FakeProbe {
                        remote,
                        node: node_id(2),
                        peers: Vec::new(),
                        status: ProbeStatus::Complete,
                    }
                }
            },
            || {},
            |_| {},
        );

        assert_eq!(stats.total, 2);
        assert_eq!(stats.reachable, 2);
        assert!(book.address_info_by_node_id.contains_key(&node_id(1)));
        assert!(book.address_info_by_node_id.contains_key(&node_id(2)));
        assert!(nodes.was_seen(&endpoint("2.2.2.2:2")));
        assert_eq!(stats.todo, 0);
    }

    #[test]
    fn a_failed_probe_is_dropped_without_touching_the_book() {
        let mut nodes = NodeQueue::new();
        nodes.enqueue(endpoint("1.1.1.1:1"));
        let mut book = AddressBook::new();
        let mut probes = Vec::new();
        let stats = drive(
            &mut probes,
            &mut nodes,
            &mut book,
            node_id(99),
            MAX_CONCURRENT_PROBES,
            Some(5),
            |remote| FakeProbe {
                remote,
                node: node_id(1),
                peers: Vec::new(),
                status: ProbeStatus::Failed("boom".to_string()),
            },
            || {},
            |_| {},
        );
        assert_eq!(stats.total, 0);
        assert!(probes.is_empty());
        assert_eq!(stats.tried, 1);
    }

    #[test]
    fn a_running_probe_is_kept_and_the_round_cap_stops_the_loop() {
        let mut nodes = NodeQueue::new();
        nodes.enqueue(endpoint("1.1.1.1:1"));
        let mut book = AddressBook::new();
        let mut probes = Vec::new();
        let mut sleeps = 0;
        let stats = drive(
            &mut probes,
            &mut nodes,
            &mut book,
            node_id(99),
            MAX_CONCURRENT_PROBES,
            Some(3),
            |remote| FakeProbe {
                remote,
                node: NodeId::default(),
                peers: Vec::new(),
                status: ProbeStatus::Running,
            },
            || sleeps += 1,
            |_| {},
        );
        assert_eq!(probes.len(), 1);
        assert_eq!(sleeps, 3);
        assert_eq!(stats.trying, 1);
        assert_eq!(stats.todo, 0);
    }

    #[test]
    fn the_concurrency_cap_limits_created_probes() {
        let mut nodes = NodeQueue::new();
        for index in 0..5u8 {
            nodes.enqueue(endpoint(&format!("1.1.1.{index}:1")));
        }
        let mut book = AddressBook::new();
        let mut probes = Vec::new();
        let mut created = 0;
        drive(
            &mut probes,
            &mut nodes,
            &mut book,
            node_id(99),
            2,
            Some(1),
            |remote| {
                created += 1;
                FakeProbe {
                    remote,
                    node: NodeId::default(),
                    peers: Vec::new(),
                    status: ProbeStatus::Running,
                }
            },
            || {},
            |_| {},
        );
        assert_eq!(created, 2);
        assert_eq!(probes.len(), 2);
        assert_eq!(nodes.len(), 3);
    }
}
