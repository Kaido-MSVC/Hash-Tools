use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::hashing::{self, Algorithm, Digests, HashError, HexCase};
use crate::i18n::Language;
use crate::jobs::{Event, Job, Outcome, Traversal};
use crate::manifest::{self, Output, Status, VerifyEvent};
use crate::scope::Root;

const EMPTY: [&str; Algorithm::ALL.len()] = [
    "d41d8cd98f00b204e9800998ecf8427e",
    "da39a3ee5e6b4b0d3255bfef95601890afd80709",
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
    "a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a",
    "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470",
    "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
];
const ABC: [&str; Algorithm::ALL.len()] = [
    "900150983cd24fb0d6963f7d28e17f72",
    "a9993e364706816aba3e25717850c26c9cd0d89d",
    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
    "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532",
    "4e03657aea45a94fc7d47ba826c8d667c0d1e6e33a64a036ec44f58fa12d6c45",
    "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
];

fn digest(path: &Path, algorithms: &[Algorithm]) -> Digests {
    let file = hashing::open_source(path).expect("fixture opens");
    hashing::hash_file(
        &file,
        algorithms,
        &AtomicBool::new(false),
        &mut [0; 127],
        |_, _| {},
    )
    .expect("fixture hashes")
}

fn outcome(job: Job) -> Outcome {
    let worker = job.start().expect("worker starts");
    loop {
        if let Event::Done(result) = worker.events.recv().expect("worker reports") {
            return result.expect("job completes");
        }
    }
}

#[test]
fn a_late_cancellation_disregards_queued_success() {
    let directory = tempfile::tempdir().expect("scratch");
    let file = directory.path().join("file.txt");
    fs::write(&file, b"abc").expect("fixture");
    let task = Job::Match {
        path: file.clone(),
        algorithms: &[Algorithm::Sha256],
        expected: ABC[2].into(),
    }
    .start()
    .expect("worker starts");
    loop {
        if let Event::Done(result) = task
            .events
            .recv_timeout(Duration::from_secs(10))
            .expect("worker reports")
        {
            assert!(matches!(
                result,
                Ok(Outcome::Matched {
                    matched: Some(Algorithm::Sha256),
                    ..
                })
            ));
            task.stop.store(true, Ordering::Relaxed);
            assert!(matches!(task.finish(result), Err(HashError::Cancelled)));
            break;
        }
    }
    fs::rename(&file, directory.path().join("released.txt")).expect("worker released its file");
}

#[test]
fn repeated_batch_completes_with_distinct_read_failures() {
    let temporary = tempfile::tempdir().expect("scratch");
    let root = temporary.path();
    let files: Vec<_> = (0..512)
        .map(|index| {
            let path = root.join(format!("繁中 日本語 !#& [{index:04}].txt"));
            fs::write(&path, b"abc").expect("fixture");
            path
        })
        .collect();
    let batch = || Job::Batch {
        files: files.clone(),
        algorithms: Algorithm::ALL.to_vec(),
    };
    assert!(matches!(
        outcome(batch()),
        Outcome::Batch {
            complete: 512,
            failed: 0
        }
    ));
    fs::remove_file(&files[0]).expect("remove one synthetic input");
    let writer = OpenOptions::new()
        .write(true)
        .open(&files[1])
        .expect("lock another input");
    assert!(matches!(
        outcome(batch()),
        Outcome::Batch {
            complete: 510,
            failed: 2
        }
    ));
    drop(writer);
    assert!(matches!(
        outcome(batch()),
        Outcome::Batch {
            complete: 511,
            failed: 1
        }
    ));
}

#[test]
fn standard_vectors_and_hash_detection() {
    let dir = tempfile::tempdir().expect("scratch");
    for (bytes, expected) in [(b"".as_slice(), EMPTY), (b"abc".as_slice(), ABC)] {
        let path = dir.path().join("測試 日本語 abc.txt");
        fs::write(&path, bytes).expect("fixture");
        let result = digest(&path, &Algorithm::ALL);
        for (algorithm, value) in Algorithm::ALL.into_iter().zip(expected) {
            assert_eq!(result.value(algorithm), Some(value));
            let upper = format!("   {}\t", value.to_ascii_uppercase());
            assert!(Algorithm::candidates(&upper).contains(&algorithm));
        }
    }
    for bad in [
        "",
        "12",
        &"Z".repeat(64),
        &format!("{} {}", "f".repeat(30), "f".repeat(33)),
    ] {
        assert_eq!(Algorithm::candidates(bad), []);
    }
}

/// Returns the input pattern of the official BLAKE3 `test_vectors.json`.
fn blake3_pattern(length: usize) -> Vec<u8> {
    (0..=250).cycle().take(length).collect()
}

#[test]
fn keccak_and_blake3_match_published_vectors() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("vector.bin");
    let fox = b"The quick brown fox jumps over the lazy dog".to_vec();
    for (bytes, algorithm, expected) in [
        (
            fox,
            Algorithm::Keccak256,
            "4d741b6f1eb29cb2a9b9911c82f56fa8d73b04959d3d9d222895df6c0b28aa15",
        ),
        (
            blake3_pattern(1024),
            Algorithm::Blake3,
            "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7",
        ),
        (
            blake3_pattern(1025),
            Algorithm::Blake3,
            "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444",
        ),
        (
            blake3_pattern(102_400),
            Algorithm::Blake3,
            "bc3e3d41a1146b069abffad3c0d44860cf664390afce4d9661f7902e7943e085",
        ),
    ] {
        fs::write(&path, bytes).expect("fixture");
        assert_eq!(
            digest(&path, &[algorithm]).value(algorithm),
            Some(expected),
            "{algorithm:?}"
        );
    }
    for bytes in [b"".as_slice(), b"abc"] {
        fs::write(&path, bytes).expect("fixture");
        let result = digest(&path, &[Algorithm::Keccak256, Algorithm::Sha3_256]);
        assert_ne!(
            result.value(Algorithm::Keccak256),
            result.value(Algorithm::Sha3_256)
        );
    }
}

#[test]
fn threaded_and_sequential_updates_agree() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("large.bin");
    // One full buffer goes to threads, and the short tail stays on the calling thread.
    fs::write(&path, blake3_pattern(hashing::BUFFER_SIZE + 1000)).expect("fixture");
    let file = hashing::open_source(&path).expect("fixture opens");
    let threaded = hashing::hash_file(
        &file,
        &Algorithm::ALL,
        &AtomicBool::new(false),
        &mut vec![0; hashing::BUFFER_SIZE],
        |_, _| {},
    )
    .expect("fixture hashes");
    assert_eq!(threaded.values, digest(&path, &Algorithm::ALL).values);
}

#[test]
fn match_accepts_0x_and_honors_the_chosen_algorithm() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("file.txt");
    fs::write(&path, b"abc").expect("fixture");
    let run = |expected: &str, chosen| {
        let Outcome::Matched { matched, digests } = outcome(Job::Match {
            path: path.clone(),
            algorithms: Algorithm::choices(expected, chosen),
            expected: expected.to_owned(),
        }) else {
            panic!("match job returns a match outcome");
        };
        (matched, digests.values.len())
    };
    for (algorithm, value) in Algorithm::ALL.into_iter().zip(ABC) {
        assert_eq!(algorithm.digits(), value.len());
        for expected in [
            format!("0x{value}"),
            format!(" 0X{} ", value.to_ascii_uppercase()),
        ] {
            assert_eq!(run(&expected, None), (Some(algorithm), 1), "{expected}");
            assert_eq!(run(&expected, Some(algorithm)), (Some(algorithm), 1));
        }
    }
    // The digest is right, but for another algorithm than the chosen one.
    assert_eq!(run(ABC[4], Some(Algorithm::Keccak256)), (None, 1));
    assert_eq!(run(&format!("0x{}", EMPTY[5]), None), (None, 4));

    assert_eq!(Algorithm::choices(ABC[0], Some(Algorithm::Blake3)), []);
    for bad in ["0x", "0x0x", &format!("0x{}", &ABC[2][2..])] {
        assert_eq!(Algorithm::candidates(bad), [], "{bad}");
    }
}

#[test]
fn scan_deduplicates_and_respects_recursion() {
    let dir = tempfile::tempdir().expect("scratch");
    let first = dir.path().join("空 白.txt");
    fs::write(&first, b"1").expect("fixture");
    let child = dir.path().join("日本語");
    fs::create_dir(&child).expect("nested fixture");
    fs::write(child.join("二.txt"), b"2").expect("fixture");
    let scan = |recurse| {
        outcome(Job::Scan {
            paths: vec![first.clone(), dir.path().to_owned(), first.clone()],
            known: HashSet::new(),
            recurse,
        })
    };
    let Outcome::Added(direct) = scan(Traversal::Direct) else {
        panic!("expected scan result");
    };
    assert_eq!((direct.files.len(), direct.duplicates), (1, 2));
    let Outcome::Added(recursive) = scan(Traversal::Recursive) else {
        panic!("expected scan result");
    };
    assert_eq!((recursive.files.len(), recursive.duplicates), (2, 2));
}

#[test]
fn batch_compare_and_match_use_the_worker() {
    let dir = tempfile::tempdir().expect("scratch");
    let a = dir.path().join("A.txt");
    let b = dir.path().join("B.txt");
    let missing = dir.path().join("missing.txt");
    fs::write(&a, b"abc").expect("fixture");
    fs::write(&b, b"abc").expect("fixture");
    let result = outcome(Job::Batch {
        files: vec![a.clone(), b.clone(), missing],
        algorithms: Algorithm::ALL.to_vec(),
    });
    assert!(matches!(
        result,
        Outcome::Batch {
            complete: 2,
            failed: 1
        }
    ));
    for (expected, kind) in [
        (ABC[2], Some(Algorithm::Sha256)),
        (ABC[4], Some(Algorithm::Sha3_256)),
        (ABC[5], Some(Algorithm::Keccak256)),
        (ABC[6], Some(Algorithm::Blake3)),
        (EMPTY[4], None),
    ] {
        let result = outcome(Job::Match {
            path: a.clone(),
            algorithms: Algorithm::candidates(expected),
            expected: expected.to_ascii_uppercase(),
        });
        let Outcome::Matched { matched, digests } = result else {
            panic!("match job returns a match outcome");
        };
        assert_eq!(matched, kind);
        let actual = digests.unlabeled(HexCase::Upper);
        if kind.is_some() {
            assert_eq!(actual, expected.to_ascii_uppercase());
        } else {
            let lines = Algorithm::candidates(expected).iter().map(|kind| {
                let value = ABC[kind.index()].to_ascii_uppercase();
                format!("{}  {value}", kind.name())
            });
            assert_eq!(actual, lines.collect::<Vec<_>>().join("\n"));
        }
    }
    let compare = || {
        outcome(Job::Compare {
            files: [a.clone(), b.clone()],
            algorithm: Algorithm::Sha256,
        })
    };
    assert!(matches!(compare(), Outcome::Compared { exact: true, .. }));
    fs::write(&b, b"abd").expect("different contents, same length");
    assert!(matches!(compare(), Outcome::Compared { exact: false, .. }));
    assert_eq!(fs::read(a).expect("source retained"), b"abc");
}

#[test]
fn stop_and_write_safety() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("changing.bin");
    fs::write(&path, [0; 256]).expect("fixture");
    let file = hashing::open_source(&path).expect("fixture opens with exclusive writer sharing");
    assert_eq!(
        OpenOptions::new()
            .write(true)
            .open(&path)
            .expect_err("writer blocked")
            .raw_os_error(),
        Some(32)
    );
    let stop = AtomicBool::new(false);
    let result = hashing::hash_file(&file, &Algorithm::ALL, &stop, &mut [0; 32], |done, _| {
        if done != 0 {
            stop.store(true, Ordering::Relaxed);
        }
    });
    assert!(matches!(result, Err(HashError::Cancelled)));
    drop(file);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .expect("file reopens after cancellation");
    let result = hashing::hash_file(
        &file,
        &Algorithm::ALL,
        &AtomicBool::new(false),
        &mut [0; 32],
        |done, _| {
            if done == 0 {
                file.set_len(4).expect("simulate independent file change");
            }
        },
    );
    assert!(matches!(result, Err(HashError::Changed)));
}

fn verify_rows(list: &Path, root: &Path) -> Vec<manifest::Verification> {
    let mut rows = Vec::new();
    manifest::verify(list, root, &AtomicBool::new(false), |event| {
        if let VerifyEvent::Row(row) = event {
            rows.push(row);
        }
    })
    .expect("verification completes");
    rows
}

#[test]
fn list_name_selects_the_algorithm_for_64_digit_entries() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().canonicalize().expect("path");
    fs::write(root.join("file.txt"), b"abc").expect("fixture");
    for (name, digest, status) in [
        ("SHA256SUMS.txt", ABC[2], Status::Pass),
        ("checksums.txt", ABC[2], Status::Pass),
        ("file.txt.sha3-256", ABC[4], Status::Pass),
        ("SHA3_256SUMS", ABC[4], Status::Pass),
        ("file.txt.keccak256", ABC[5], Status::Pass),
        ("checksums.txt", ABC[5], Status::Pass),
        ("file.txt.b3", ABC[6], Status::Pass),
        ("B3SUMS", ABC[6], Status::Pass),
        ("blake3-1.8.9-checksums.txt", ABC[2], Status::Pass),
        ("blake3-1.8.9.zip.sha256", ABC[2], Status::Pass),
        ("checksums.txt", ABC[6], Status::Pass),
        ("BLAKE3SUMS.txt", ABC[5], Status::Mismatch),
        ("KECCAK256SUMS.txt", ABC[4], Status::Mismatch),
        ("SHA256SUMS.txt", ABC[4], Status::Mismatch),
        ("sha3-256-tool.zip.sha256", ABC[2], Status::Pass),
        ("checksums.txt", EMPTY[4], Status::Mismatch),
        ("SHA3-256SUMS.txt", ABC[2], Status::Mismatch),
        ("SHA3-256SUMS.txt", ABC[3], Status::Pass),
    ] {
        let list = root.join(name);
        fs::write(&list, format!("{digest}  file.txt\n0x{digest}  file.txt\n")).expect("list");
        for row in verify_rows(&list, &root) {
            assert_eq!(row.status, status, "{name} line {}", row.line);
        }
    }
}

#[test]
fn renamed_sha3_list_passes_with_an_explanation() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().canonicalize().expect("path");
    let path = root.join("file.txt");
    fs::write(&path, b"abc").expect("fixture");
    let source = (path.clone(), digest(&path, &[Algorithm::Sha3_256]));
    let list = root.join(Algorithm::Sha3_256.manifest_name());
    let mut contents = Vec::new();
    manifest::write_manifest(
        &mut contents,
        &root,
        Algorithm::Sha3_256,
        &[source],
        HexCase::Lower,
    )
    .expect("write");
    fs::write(&list, contents).expect("list");
    let renamed = root.join("checksums.txt");
    fs::rename(&list, &renamed).expect("rename the list");

    let rows = verify_rows(&renamed, &root);
    assert_eq!(rows[0].status, Status::Pass);
    let details = rows[0].details.get(Language::English);
    assert!(
        details.starts_with("Matches SHA3-256 (the list name doesn't specify the algorithm)"),
        "{details}"
    );

    fs::write(&path, b"abd").expect("change the source");
    assert_eq!(verify_rows(&renamed, &root)[0].status, Status::Mismatch);
}

#[test]
fn manifest_round_trip_and_protected_destinations() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().canonicalize().expect("path");
    let path = root.join("繁體中文　日本語 空白.txt");
    fs::write(&path, b"abc").expect("fixture");
    let source = (path.clone(), digest(&path, &Algorithm::ALL));
    for kind in Algorithm::ALL {
        let list = root.join(kind.manifest_name());
        let output = Output::inspect(&list).expect("new target");
        assert!(!output.needs_confirmation());
        output
            .write(|writer| {
                manifest::write_manifest(
                    writer,
                    &root,
                    kind,
                    std::slice::from_ref(&source),
                    HexCase::Upper,
                )
            })
            .expect("write");
        let records = verify_rows(&list, &root);
        assert_eq!(records[0].status, Status::Pass);
        assert!(
            Output::inspect(&path)
                .expect("existing source")
                .ensure_not_verified(&records)
                .is_err()
        );
    }
    let destination = root.join("SHA256SUMS.txt");
    let old = fs::read(&destination).expect("contents");
    let output = Output::inspect(&destination).expect("existing");
    assert!(output.needs_confirmation());
    assert!(
        output
            .ensure_unrelated(std::slice::from_ref(&destination))
            .is_err()
    );
    let unrelated = root.join("renamed.txt");
    fs::rename(&destination, &unrelated).expect("simulate substitution");
    fs::write(&destination, "new file").expect("different identity");
    assert!(output.write(|writer| writer.write_all(b"replace")).is_err());
    assert_eq!(
        fs::read(&destination).expect("replacement intact"),
        b"new file"
    );
    let confirmed = Output::inspect(&destination).expect("confirmed destination");
    confirmed
        .write(|writer| writer.write_all(b"approved"))
        .expect("overwrite");
    assert_eq!(
        fs::read(&destination).expect("replacement contents"),
        b"approved"
    );
    assert_eq!(fs::read(&unrelated).expect("original retained"), old);

    let missing = root.join("new.txt");
    let unconfirmed = Output::inspect(&missing).expect("missing path");
    fs::write(&missing, "appeared").expect("race fixture");
    assert!(
        unconfirmed
            .write(|writer| writer.write_all(b"replace"))
            .is_err()
    );
    assert_eq!(
        fs::read(missing).expect("newly created file retained"),
        b"appeared"
    );
}

#[test]
fn overwrite_requires_the_confirmed_directory_and_file_snapshot() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().join("output");
    fs::create_dir(&root).expect("fixture directory");
    let original = root.join("report.txt");
    fs::write(&original, b"initial").expect("fixture");
    let output = Output::inspect(&original).expect("target for confirmation");
    fs::write(&original, b"edited after confirmation").expect("ordinary edit");
    assert!(
        output
            .write(|writer| writer.write_all(b"new report"))
            .is_err()
    );
    assert_eq!(
        fs::read(&original).expect("edited target intact"),
        b"edited after confirmation"
    );

    let report = root.join("new.txt");
    let output = Output::inspect(&report).expect("missing destination");
    fs::rename(&root, dir.path().join("old-output")).expect("move selected directory");
    fs::create_dir(&root).expect("recreate named directory");
    assert!(
        output
            .write(|writer| writer.write_all(b"new report"))
            .is_err()
    );
    assert!(!report.exists());

    let hard_link = root.join("alias.txt");
    let protected = dir.path().join("old-output").join("report.txt");
    fs::hard_link(&protected, &hard_link).expect("second name for fixture");
    assert!(Output::inspect(&hard_link).is_err());
}

#[test]
fn verify_reports_all_input_categories_and_blocks_nonlocal_paths() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().join("root");
    fs::create_dir(&root).expect("root");
    let path = root.join("a b.txt");
    fs::write(&path, b"abc").expect("fixture");
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, b"abc").expect("fixture");
    fs::hard_link(&outside, root.join("alias.txt")).expect("hard link fixture");
    let held = root.join("held.txt");
    let _writer = File::create(&held).expect("hold file open for writing");
    let lines = [
        format!("\u{feff}{}  ./a b.txt\r", ABC[2]),
        format!("{} *a b.txt", EMPTY[2]),
        format!("{} *missing.txt", ABC[2]),
        "broken".into(),
        format!("{} *held.txt", ABC[2]),
        format!("{} *../outside.txt", ABC[2]),
        format!(r"{} *\\invalid.example.invalid\share\a.txt", ABC[2]),
        format!(r"{} *C:\outside.txt", ABC[2]),
        format!("{} *a b.txt:stream", ABC[2]),
        format!("{} *NUL", ABC[2]),
        format!("{} *alias.txt", ABC[2]),
    ];
    let list = dir.path().join("incoming.txt");
    fs::write(&list, lines.join("\n")).expect("fixture");
    let statuses: Vec<_> = verify_rows(&list, &root)
        .into_iter()
        .map(|row| row.status)
        .collect();
    assert_eq!(
        statuses,
        [
            Status::Pass,
            Status::Mismatch,
            Status::Missing,
            Status::Format,
            Status::Read,
            Status::Blocked,
            Status::Blocked,
            Status::Blocked,
            Status::Blocked,
            Status::Blocked,
            Status::Blocked
        ]
    );
    assert!(Root::open(Path::new(r"\\invalid.example.invalid\share")).is_err());
    assert_eq!(fs::read(outside).expect("outside fixture retained"), b"abc");
}

#[test]
fn verification_blocks_junctions_and_scan_avoids_a_loop() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().join("root");
    let outside = dir.path().join("outside");
    fs::create_dir(&root).expect("root");
    fs::create_dir(&outside).expect("outside");
    fs::write(root.join("regular.txt"), b"abc").expect("inside");
    fs::write(outside.join("outside.txt"), b"abc").expect("outside");
    for (name, target) in [("redirect", &outside), ("loop", &root)] {
        let output = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:HASH_TOOLS_FIXTURE_LINK -Target $env:HASH_TOOLS_FIXTURE_TARGET | Out-Null"])
            .env("HASH_TOOLS_FIXTURE_LINK", root.join(name)).env("HASH_TOOLS_FIXTURE_TARGET", target)
            .output().expect("junction tooling");
        assert!(
            output.status.success(),
            "junction creation failed: {:?}",
            output.stderr
        );
    }
    let list = dir.path().join("incoming.txt");
    fs::write(
        &list,
        format!(
            "{} *redirect/outside.txt\n{} *loop/regular.txt",
            ABC[2], ABC[2]
        ),
    )
    .expect("fixture");
    let records = verify_rows(&list, &root);
    assert_eq!(records[0].status, Status::Blocked);
    assert_eq!(records[1].status, Status::Blocked);
    assert!(Root::open(&root.join("redirect")).is_err());
    let result = outcome(Job::Scan {
        paths: vec![root],
        known: HashSet::new(),
        recurse: Traversal::Recursive,
    });
    let Outcome::Added(scan) = result else {
        panic!("expected scan result");
    };
    assert_eq!((scan.files.len(), scan.skipped), (1, 2));
    assert_eq!(
        fs::read(outside.join("outside.txt")).expect("outside retains its file"),
        b"abc"
    );
}

#[test]
fn long_path_and_manifest_resource_limits() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path();
    let part = "long-segment-".repeat(7);
    let nested = root.join(&part).join(&part).join(&part);
    fs::create_dir_all(&nested).expect("long path");
    let name = "目錄 日本語.txt";
    let file = nested.join(name);
    fs::write(&file, b"abc").expect("fixture");
    assert!(file.as_os_str().len() > 260, "fixture must exceed MAX_PATH");
    assert_eq!(
        digest(&file, &[Algorithm::Sha256]).value(Algorithm::Sha256),
        Some(ABC[2])
    );
    let list = root.join("incoming.txt");
    fs::write(&list, format!("{} *{part}/{part}/{part}/{name}\n", ABC[2])).expect("list");
    assert_eq!(verify_rows(&list, root)[0].status, Status::Pass);

    for bytes in [
        vec![b'x'; 16 * 1024 + 1],
        vec![b'\n'; manifest::MAX_ENTRIES + 1],
        vec![b'x'; 16 * 1024 * 1024 + 1],
    ] {
        fs::write(&list, bytes).expect("over-limit fixture");
        assert!(manifest::verify(&list, root, &AtomicBool::new(false), |_| {}).is_err());
    }
}

#[test]
#[ignore = "Requires Windows Developer Mode or symlink creation privilege"]
fn manifest_blocks_file_symlinks() {
    let dir = tempfile::tempdir().expect("scratch");
    let root = dir.path().join("root");
    fs::create_dir(&root).expect("root");
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, b"abc").expect("outside");
    std::os::windows::fs::symlink_file(&outside, root.join("link.txt"))
        .expect("create Windows file symlink");
    let list = dir.path().join("manifest.txt");
    fs::write(&list, format!("{} *link.txt", ABC[2])).expect("list");
    assert_eq!(verify_rows(&list, &root)[0].status, Status::Blocked);
    assert_eq!(fs::read(outside).expect("outside file left intact"), b"abc");
}

#[test]
fn permission_error_is_reported_and_file_is_untouched() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("denied.txt");
    fs::write(&path, b"abc").expect("fixture");
    let run = |args: &[&str]| {
        Command::new("icacls.exe")
            .arg(&path)
            .args(args)
            .output()
            .expect("icacls")
    };
    assert!(
        run(&["/deny", "*S-1-1-0:(RD)"]).status.success(),
        "deny read on fixture"
    );
    let error = hashing::open_source(&path).expect_err("access must be denied");
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    let list = dir.path().join("incoming.txt");
    fs::write(&list, format!("{} *denied.txt", ABC[2])).expect("list");
    assert_eq!(verify_rows(&list, dir.path())[0].status, Status::Read);
    assert!(
        run(&["/remove:d", "*S-1-1-0"]).status.success(),
        "restore transient fixture ACL"
    );
    assert_eq!(fs::read(path).expect("source retained"), b"abc");
}

#[test]
#[ignore = "Run explicitly in release mode for the 1 GiB system-oracle check"]
fn one_gib_against_powershell_get_file_hash() {
    large_hash_against_powershell(1 << 30, [0; 3]);
}

#[test]
#[ignore = "Run explicitly in release mode for the >4 GiB system-oracle check"]
fn over_four_gib_against_powershell_get_file_hash() {
    large_hash_against_powershell((1 << 32) + 3, *b"abc");
}

/// Run with `cargo test --release one_gib_match -- --ignored --nocapture`.
#[test]
#[ignore = "Run explicitly in release mode to time a 1 GiB match"]
fn one_gib_match_timing() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("large.bin");
    let block = blake3_pattern(hashing::BUFFER_SIZE);
    let mut fixture = File::create(&path).expect("fixture");
    for _ in 0..1024 {
        fixture.write_all(&block).expect("write fixture");
    }
    drop(fixture);
    let file = hashing::open_source(&path).expect("fixture");
    let candidates = Algorithm::candidates(ABC[2]);
    // Reads below the threading threshold keep every algorithm on the calling thread.
    let run = |label: &str, algorithms: &[Algorithm], buffer: usize| {
        let (mut best, mut values) = (Duration::MAX, Vec::new());
        for _ in 0..2 {
            (&file).rewind().expect("rewind");
            let start = Instant::now();
            values = hashing::hash_file(
                &file,
                algorithms,
                &AtomicBool::new(false),
                &mut vec![0; buffer],
                |_, _| {},
            )
            .expect("fixture hashes")
            .values;
            best = best.min(start.elapsed());
        }
        eprintln!("{label}: {:.3} s", best.as_secs_f64());
        values
    };
    let sequential = run("four algorithms, one thread", candidates, 128 * 1024);
    let threaded = run(
        "four algorithms, threaded",
        candidates,
        hashing::BUFFER_SIZE,
    );
    assert_eq!(sequential, threaded);
    for kind in candidates {
        run(kind.name(), &[*kind], hashing::BUFFER_SIZE);
    }
}

fn large_hash_against_powershell(length: u64, tail: [u8; 3]) {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("large.bin");
    let mut fixture = File::create(&path).expect("fixture");
    fixture
        .seek(SeekFrom::Start(length - 3))
        .expect("position the final bytes");
    fixture.write_all(&tail).expect("write final bytes");
    drop(fixture);
    let file = hashing::open_source(&path).expect("fixture");
    let mut buffer = vec![0; hashing::BUFFER_SIZE];
    let start = Instant::now();
    let value = hashing::hash_file(
        &file,
        &Algorithm::ALL,
        &AtomicBool::new(false),
        &mut buffer,
        |_, _| {},
    )
    .expect("stream complete file");
    eprintln!(
        "All algorithms: {} bytes in {:.3} s",
        value.bytes,
        start.elapsed().as_secs_f64()
    );
    assert_eq!(value.bytes, length);
    for (kind, result) in value.values {
        let algo = kind.name().replace('-', "");
        // Get-FileHash has no SHA-3 support, so that digest comes from .NET directly.
        let script = if matches!(kind, Algorithm::Keccak256 | Algorithm::Blake3) {
            continue; // Neither PowerShell nor .NET provides them. The published vectors cover them.
        } else if kind == Algorithm::Sha3_256 {
            "$ErrorActionPreference='Stop'; $file=[IO.File]::OpenRead($env:HASH_TOOLS_TEST_FILE); [Convert]::ToHexString([Security.Cryptography.SHA3_256]::HashData($file))"
        } else {
            "$ErrorActionPreference='Stop'; (Get-FileHash -LiteralPath $env:HASH_TOOLS_TEST_FILE -Algorithm $env:HASH_TOOLS_TEST_ALGO).Hash"
        };
        let output = Command::new("pwsh.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("HASH_TOOLS_TEST_FILE", &path)
            .env("HASH_TOOLS_TEST_ALGO", algo)
            .output()
            .expect("PowerShell oracle");
        assert!(
            output.status.success(),
            "PowerShell oracle failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            result.eq_ignore_ascii_case(String::from_utf8_lossy(&output.stdout).trim()),
            "{kind:?} differs"
        );
        eprintln!("{}  {}", kind.name(), result);
    }
}
