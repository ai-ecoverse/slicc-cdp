use super::*;
use crate::net::ReceiveLimits;

const MIB: u64 = 1024 * 1024;
const RANGE: &str = "har-start: --receive-limit-mib must be a whole number of MiB from 1 to 1048576\n";
const ONCE: &str = "har-start: --receive-limit-mib may be given at most once\n";

fn invocation(command: &str, flags: &[&str]) -> Invocation {
    let mut args = vec![command.to_string()];
    if command == "har-start" {
        args.push("traffic.har".into());
    }
    args.extend(flags.iter().map(|flag| flag.to_string()));
    let invocation = crate::args::parse(&args).unwrap();
    crate::args::validate(&invocation, crate::spec::lookup(command).unwrap()).unwrap();
    invocation
}

#[test]
fn without_the_flag_a_recording_has_no_lifetime_receive_limit() {
    for command in ["har-start", "record"] {
        let parsed = invocation(command, &[]);
        assert_eq!(precheck(&parsed), None);
        assert_eq!(receive_limits(&parsed), Ok(None));
    }
    assert_eq!(receive_limit_mib(&[]), Ok(None));
}

#[test]
fn the_flag_takes_whole_mebibytes_from_1_to_1048576_on_both_commands() {
    for command in ["har-start", "record"] {
        for (value, messages) in [
            ("1", 1_171),
            ("2", 2_343),
            ("128", 150_000),
            ("129", 151_171),
            ("256", 300_000),
            ("1024", 1_200_000),
            ("1048576", 1_228_800_000),
        ] {
            let mib: u64 = value.parse().unwrap();
            let expected = Ok(Some(ReceiveLimits { messages, bytes: mib * MIB }));
            for flags in [vec!["--receive-limit-mib".to_string(), value.to_string()], vec![format!("--receive-limit-mib={value}")]] {
                let flags: Vec<&str> = flags.iter().map(String::as_str).collect();
                let parsed = invocation(command, &flags);
                assert_eq!(precheck(&parsed), None, "{command} {value}");
                assert_eq!(receive_limits(&parsed), expected, "{command} {value}");
            }
        }
    }
}

#[test]
fn a_second_receive_limit_flag_is_refused_at_parse_even_when_equal_valid_or_spelled_differently() {
    for command in ["har-start", "record"] {
        for flags in [
            vec!["--receive-limit-mib=256", "--receive-limit-mib=512"],
            vec!["--receive-limit-mib=256", "--receive-limit-mib=256"],
            vec!["--receive-limit-mib", "256", "--receive-limit-mib", "256"],
            vec!["--receive-limit-mib=256", "--receive-limit-mib", "256"],
            vec!["--receive-limit-mib", "1", "--receive-limit-mib=2"],
            vec!["--receive-limit-mib=1", "--receive-limit-mib=1", "--receive-limit-mib=1"],
            vec!["--receive-limit-mib=abc", "--receive-limit-mib=256"],
            vec!["--receive-limit-mib=256", "--receive-limit-mib=0"],
        ] {
            let parsed = invocation(command, &flags);
            assert_eq!(precheck(&parsed).as_deref(), Some(ONCE), "{command} {flags:?}");
            assert_eq!(receive_limits(&parsed), Err(ONCE.to_string()), "{command} {flags:?}");
        }
    }
    assert_eq!(receive_limit_mib(&["256", "2"]), Err(ONCE));
    assert_eq!(receive_limit_mib(&["256", "256"]), Err(ONCE));
    assert_eq!(RECEIVE_LIMIT_ONCE, ONCE);
}

#[test]
fn every_value_outside_the_range_or_not_plain_digits_is_refused_at_parse_with_the_range() {
    let values = [
        "0", "00", "01", "0256", "000256", "01048576", "1048577", "2097152", "", "abc", "12.5", "1.0", "+256", "-256", "-0", "1e3", " 256", "256 ", "2 56", "256.0", "0x100",
        "２５６", "٢٥٦", "99999999999999999999999", "18446744073709551616",
    ];
    for command in ["har-start", "record"] {
        for value in values {
            for flags in [
                vec!["--receive-limit-mib".to_string(), value.to_string()],
                vec![format!("--receive-limit-mib={value}")],
            ] {
                let flags: Vec<&str> = flags.iter().map(String::as_str).collect();
                let parsed = invocation(command, &flags);
                assert_eq!(precheck(&parsed).as_deref(), Some(RANGE), "{command} {value:?} {flags:?}");
                assert_eq!(receive_limits(&parsed), Err(RANGE.to_string()), "{command} {value:?}");
            }
        }
    }
    for value in values {
        assert_eq!(receive_limit_mib(&[value]), Err(RANGE), "{value:?}");
    }
    assert_eq!(RECEIVE_LIMIT_RANGE, RANGE);
}

#[test]
fn the_pure_parser_has_no_build_branch_and_reads_only_its_values() {
    assert_eq!(receive_limit_mib(&["1"]), Ok(Some(1)));
    assert_eq!(receive_limit_mib(&["256"]), Ok(Some(256)));
    assert_eq!(receive_limit_mib(&["1048576"]), Ok(Some(1_048_576)));
    let source = include_str!("../har.rs");
    let start = source.find("fn receive_limit_mib(").unwrap();
    let end = start + source[start..].find("\nfn content_mode(").unwrap();
    let body = &source[start..end];
    assert!(body.contains(r#"invocation.repeated("receive-limit-mib")"#));
    for forbidden in ["cfg!", "wasi", "kernel", "KERNEL", "env", "session", "Session", "state", "fs::", "read(", "cdp", "config"] {
        assert!(!body.contains(forbidden), "{forbidden}");
    }
}

#[test]
fn the_budget_comes_only_from_the_command_flag() {
    let commands = include_str!("../commands.rs");
    assert_eq!(commands.matches(concat!("ReceiveBudget", "::new")).count(), 1);
    assert_eq!(commands.matches(concat!("ReceiveBudget", "::default")).count(), 1);
    assert!(commands.contains(r#"let budget = match matches!(command, "har-start" | "record").then(|| crate::har::receive_limits(invocation)).transpose() {"#));
    assert!(commands.contains(concat!(
        "Ok(limits) => limits.map(|limits| limits.map_or_else(crate::net::ReceiveBudget",
        "::default, crate::net::ReceiveBudget",
        "::new)),"
    )));
}

#[test]
fn a_receive_limit_warning_names_the_limit_that_was_set_and_its_value() {
    use crate::net::{Dimension, ReceiveLimit, RECEIVE_MESSAGE_LIMIT};
    let prefix = "har-start: the recording ended because the browser connection reached its receive limit";
    let warning = |mib| {
        let limits = ReceiveLimits::from_mib(mib).unwrap();
        [
            (Dimension::Bytes, limits.bytes),
            (Dimension::Messages, limits.messages),
            (Dimension::MessageSize, RECEIVE_MESSAGE_LIMIT),
        ]
        .map(|(dimension, limit)| receive_limit_warning(&ReceiveLimit { dimension, observed: limit + 1, limit }))
    };
    for (mib, bytes, messages) in [
        (1, "(1 MiB)", "(1,171 messages)"),
        (2, "(2 MiB)", "(2,343 messages)"),
        (128, "(128 MiB)", "(150,000 messages)"),
        (256, "(256 MiB)", "(300,000 messages)"),
        (1_048_576, "(1048576 MiB)", "(1,228,800,000 messages)"),
    ] {
        assert_eq!(
            warning(mib),
            [
                format!("{prefix} {bytes}\n"),
                format!("{prefix} {messages}\n"),
                format!("{prefix} (12 MiB per message)\n"),
            ]
        );
    }
    for (count, text) in [(0, "0"), (999, "999"), (1_000, "1,000"), (1_171, "1,171"), (150_000, "150,000"), (1_200_000, "1,200,000")] {
        assert_eq!(grouped(count), text);
    }
}

const MEMORY: &str = "Memory grows with what is recorded. In a fake-protocol run with 1 KiB payloads, peak holder RSS was about 2.6 times the 128 MiB receive budget. In a run mixing 64-byte and 4 MiB payloads, it was about 3.1 times the bytes forwarded to the holder. These measurements are not an upper bound. For long recordings, set --receive-limit-mib or stop the recording periodically.";

#[test]
fn readme_and_help_state_no_default_limit_the_option_the_message_cap_and_the_memory_cost() {
    let readme = include_str!("../../../../README.md");
    for command in ["har-start", "record"] {
        let help = crate::help::command_help(crate::spec::lookup(command).unwrap());
        for needle in [
            "A recording has no request cap and no lifetime receive limit by default.",
            "Its browser connection accepts at most 12 MiB per message, with or without --receive-limit-mib.",
            "--receive-limit-mib <n> sets a lifetime receive limit: the recording ends before it accepts a frame that would exceed n MiB in total or floor(150,000 × n / 128) messages (1,171 at 1 and 300,000 at 256), so a recording exactly at a total is still alive.",
            "The limit is shared by the recording's WebSocket connections, including a reconnect, and counts their framed input, not HTTP discovery, upgrade headers or TLS.",
            "n is a whole number of MiB in ASCII digits with no leading zero, from 1 to 1048576 (1 TiB); any other value is refused before the recording starts:",
            RANGE.trim_end(),
            "The option may be given at most once; a second one is refused before the recording starts:",
            ONCE.trim_end(),
            MEMORY,
            "A page can therefore end a recording with one message above 12 MiB, or by flooding the connection when --receive-limit-mib is set.",
            "--receive-limit-mib <n>",
            "ends the recording before it accepts a frame that would exceed n MiB in total or floor(150,000 × n / 128) messages, n from 1 to 1048576, at most once; without the option there is no lifetime limit",
        ] {
            assert!(help.contains(needle), "{command}: {needle}");
        }
        for gone in ["10,000", "request cap or", "request-cap", "kernel build", "from 128 to 1024", "by default, across", "2.5 times", "after n MiB received"] {
            assert!(!help.contains(gone), "{command}: {gone}");
        }
    }
    for needle in [
        "A `har-start` or `record` recording has no request cap and no lifetime receive limit by default.",
        "Its own browser connection accepts at most 12 MiB per WebSocket message, with or without `--receive-limit-mib`.",
        "`--receive-limit-mib <n>` on `har-start` or `record` sets a lifetime receive limit for the recording: the recording ends before it accepts a frame that would exceed `n` MiB in total or floor(150,000 × `n` / 128) messages (1,171 at 1 and 300,000 at 256), so a recording exactly at a total is still alive; without the option there is no lifetime limit.",
        "The limit is shared by the recording's WebSocket connections, including a reconnect, and counts their framed input, not HTTP discovery, upgrade headers or TLS.",
        "`n` is a whole number of MiB written in ASCII digits with no leading zero, from 1 to 1048576 (1 TiB); any other value is refused before the recording starts with",
        RANGE.trim_end(),
        "The option may be given at most once; a second one is refused before the recording starts with `har-start: --receive-limit-mib may be given at most once`.",
        MEMORY.replace("set --receive-limit-mib", "set `--receive-limit-mib`").as_str(),
        "har-start: the recording ended because the browser connection reached its receive limit (256 MiB)",
        "[--include-credentials] [--receive-limit-mib <n>] <file>",
        "[--include-credentials] [--receive-limit-mib <n>]`",
    ] {
        assert!(readme.contains(needle), "README: {needle}");
    }
    for gone in ["10,000 observed", "request cap or", "request-cap", "kernel build keeps", "from 128 to 1024", "over `limit`", "2.5 times"] {
        assert!(!readme.contains(gone), "README: {gone}");
    }
}
