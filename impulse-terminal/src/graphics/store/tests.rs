use super::*;
use crate::graphics::decode::tests::png;

fn store() -> ImageStore {
    ImageStore::new(Arc::new(|| {}))
}

fn at(line: usize, col: usize) -> Cursor {
    Cursor {
        alt: false,
        top: 100,
        line,
        col,
        columns: 80,
        lines: 24,
        cell: (10, 20),
    }
}

fn run(store: &mut ImageStore, apc: &str, at: &Cursor) -> Outcome {
    let (cmd, payload) = Command::parse(apc.as_bytes()).unwrap();
    store.handle(cmd, payload, at)
}

fn png_base64(width: u32, height: u32) -> String {
    let pixels = vec![200u8; (width * height * 4) as usize];
    BASE64.encode(png(width, height, &pixels))
}

#[test]
fn many_tiny_images_are_capped_and_evicted_in_one_pass() {
    let mut store = store();
    let started = std::time::Instant::now();
    for i in 1..=(MAX_IMAGES as u32 * 3) {
        run(
            &mut store,
            &format!("Ga=t,i={i},f=24,s=1,v=1;AAAA"),
            &at(0, 0),
        );
    }
    assert!(store.images.len() <= MAX_IMAGES);
    assert!(store.bytes <= QUOTA_BYTES);
    // The newest stay.
    assert!(store.images.contains_key(&(MAX_IMAGES as u32 * 3)));
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn named_files_under_an_automounter_are_never_touched() {
    assert!(read_named_png(b"/net/example.com/share/a.png", 0, 0).is_err());
    assert!(read_named_png(b"/Network/Servers/x/a.png", 0, 0).is_err());
    assert!(read_named_png(b"relative.png", 0, 0).is_err());
    // Worked out before anything is looked up: `..`, case, and links
    // read rather than followed.
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().canonicalize().unwrap();
    std::os::unix::fs::symlink("/net/example.com/share", dir.join("away")).unwrap();
    std::os::unix::fs::symlink("away", dir.join("chained")).unwrap();
    std::os::unix::fs::symlink("loop", dir.join("loop")).unwrap();
    std::fs::write(dir.join("a.png"), png(1, 1, &[0; 4])).unwrap();
    for path in [
        "/../net/example.com/a.png".into(),
        "/NET/example.com/a.png".into(),
        "/network/Servers/x/a.png".into(),
        dir.join("away/a.png"),
        dir.join("chained/a.png"),
        dir.join("loop"),
    ] {
        assert_eq!(resolve_outside_automounter(&path), None, "{path:?}");
    }
    assert_eq!(
        resolve_outside_automounter(&dir.join("x/../a.png").join(".")),
        None,
        "a missing folder stops the walk"
    );
    assert_eq!(
        resolve_outside_automounter(&dir.join("./a.png")),
        Some(dir.join("a.png"))
    );
    assert!(read_named_png(dir.join("a.png").to_str().unwrap().as_bytes(), 0, 0).is_ok());
}

#[test]
fn data_waiting_to_be_decoded_is_bounded() {
    // A decoder whose thread is held up: what queues past the limit is
    // dropped as bad data.
    let (hold, release) = std::sync::mpsc::channel::<()>();
    let release = std::sync::Mutex::new(release);
    let mut decoder = decode::Decoder::new(Arc::new(move || {
        let _ = release.lock().unwrap().recv();
    }));
    let job = |len: usize| decode::Job {
        slot: Pixels::default(),
        data: vec![0; len],
        format: 32,
        compressed: false,
        width: 1,
        height: 1,
    };
    let chunk = 32 << 20;
    let mut slots = Vec::new();
    for _ in 0..(decode::MAX_QUEUED_BYTES / chunk + 2) {
        let job = job(chunk);
        slots.push(Arc::clone(&job.slot));
        decoder.decode(job);
    }
    // Never more than the limit waits; what didn't fit is done, with
    // nothing.
    let waiting = slots.iter().filter(|s| s.get().is_none()).count();
    assert!(
        waiting * chunk <= decode::MAX_QUEUED_BYTES,
        "{waiting} waiting"
    );
    assert!(slots.iter().any(|s| s.get() == Some(&None)));
    drop(hold);
}

/// Wait for the decoding thread.
fn decoded(store: &ImageStore, id: u32) -> TerminalImage {
    for _ in 0..500 {
        if let Some(image) = store.image(id) {
            return image;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("image {id} never decoded");
}

#[test]
fn a_compressed_png_is_inflated_on_the_decoding_thread() {
    let mut store = store();
    let pixels = vec![90u8; 25 * 30 * 4];
    let deflated = miniz_oxide::deflate::compress_to_vec_zlib(&png(25, 30, &pixels), 6);
    let data = BASE64.encode(&deflated);
    let outcome = run(&mut store, &format!("Ga=t,f=100,o=z,i=7;{data}"), &at(0, 0));
    assert_eq!(outcome.reply.as_deref(), Some("\x1b_Gi=7;OK\x1b\\"));
    let image = decoded(&store, 7);
    assert_eq!((image.width, image.height), (25, 30));
    assert_eq!(&image.rgba[..4], &[90, 90, 90, 90]);
    // Its size from the header alone: a stream that inflates to far
    // more is read no further here.
    let mut bomb = png(25, 30, &pixels)[..33].to_vec();
    bomb.resize(MAX_TRANSMISSION_BYTES, 0);
    let deflated = miniz_oxide::deflate::compress_to_vec_zlib(&bomb, 6);
    let header = decode::inflate_start(&deflated, PNG_HEADER_BYTES).unwrap();
    assert_eq!(header.len(), PNG_HEADER_BYTES);
    assert_eq!(decode::png_size(&header), Some((25, 30)));
    let data = BASE64.encode(&deflated);
    let outcome = run(&mut store, &format!("Ga=t,f=100,o=z,i=8;{data}"), &at(0, 0));
    assert_eq!(outcome.reply.as_deref(), Some("\x1b_Gi=8;OK\x1b\\"));
    let corrupt = BASE64.encode(b"not zlib at all");
    let outcome = run(
        &mut store,
        &format!("Ga=t,f=100,o=z,i=9;{corrupt}"),
        &at(0, 0),
    );
    assert_eq!(
        outcome.reply.as_deref(),
        Some("\x1b_Gi=9;EINVAL:bad zlib data\x1b\\")
    );
}

#[test]
fn transmits_and_places_a_png() {
    let mut store = store();
    let data = png_base64(25, 30);
    let outcome = run(&mut store, &format!("Ga=T,f=100,i=7;{data}"), &at(2, 3));
    assert_eq!(outcome.reply.as_deref(), Some("\x1b_Gi=7;OK\x1b\\"));
    // 25×30 pixels in 10×20 cells: 3 columns and 2 rows; the cursor
    // goes right 3 and down 1.
    assert_eq!(outcome.cursor_move, Some((1, 6)));
    assert!(outcome.changed);
    let layer = store.layer(false, 100, 0, 24);
    assert_eq!(layer.placements.len(), 1);
    let p = &layer.placements[0];
    assert_eq!((p.row, p.col), (2, 3));
    assert_eq!((p.width, p.height), (2.5, 1.5));
    assert_eq!(p.source, [0, 0, 25, 30]);
    let image = decoded(&store, 7);
    assert_eq!(
        (image.width, image.height, image.rgba.len()),
        (25, 30, 25 * 30 * 4)
    );
}

#[test]
fn chunks_assemble_and_quiet_keeps_answers_back() {
    let mut store = store();
    let data = png_base64(4, 4);
    let (first, rest) = data.split_at(8);
    assert_eq!(
        run(
            &mut store,
            &format!("Ga=t,f=100,i=3,q=1,m=1;{first}"),
            &at(0, 0)
        ),
        Outcome::default()
    );
    let done = run(&mut store, &format!("Gm=0;{rest}"), &at(0, 0));
    assert_eq!(done.reply, None);
    assert_eq!(decoded(&store, 3).width, 4);
    // Errors still answer with q=1, not with q=2.
    let missing = run(&mut store, "Ga=p,i=99,q=1", &at(0, 0));
    assert_eq!(
        missing.reply.as_deref(),
        Some("\x1b_Gi=99;ENOENT:no such image\x1b\\")
    );
    assert_eq!(run(&mut store, "Ga=p,i=99,q=2", &at(0, 0)).reply, None);
}

#[test]
fn chunks_encoded_each_on_their_own() {
    // As chafa sends them: the command alone, each chunk's bytes
    // encoded on their own, with the unused bits of the character
    // before the padding set, then an empty last chunk.
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut store = store();
    let png = png(4, 4, &[200u8; 4 * 4 * 4]);
    run(&mut store, "Ga=T,f=100,i=4,q=2,m=1", &at(0, 0));
    for piece in png.chunks(10) {
        let mut chunk = BASE64.encode(piece).into_bytes();
        // Ten bytes end in one byte: two characters, four bits unused.
        if let Some(last) = chunk
            .iter()
            .rposition(|&c| c != b'=')
            .filter(|&i| i + 1 < chunk.len())
        {
            let index = ALPHABET.iter().position(|&c| c == chunk[last]).unwrap();
            chunk[last] = ALPHABET[index | 0x0F];
        }
        let chunk = String::from_utf8(chunk).unwrap();
        run(&mut store, &format!("Gm=1;{chunk}"), &at(0, 0));
    }
    let done = run(&mut store, "Gm=0", &at(0, 0));
    assert!(done.changed);
    assert_eq!(decoded(&store, 4).width, 4);
}

#[test]
fn queries_answer_without_storing() {
    let mut store = store();
    let outcome = run(&mut store, "Ga=q,i=31,s=1,v=1,t=d,f=24;AAAA", &at(0, 0));
    assert_eq!(outcome.reply.as_deref(), Some("\x1b_Gi=31;OK\x1b\\"));
    assert!(store.image(31).is_none() && store.images.is_empty());
    // A named file is never answered, whatever it is.
    let file = run(
        &mut store,
        "Ga=q,i=32,s=1,v=1,t=f,f=24;L2V0Yy9wYXNzd2Q=",
        &at(0, 0),
    );
    assert_eq!(file.reply, None);
    let shm = run(&mut store, "Ga=q,i=33,s=1,v=1,t=s,f=24;L2ljYXQ=", &at(0, 0));
    assert_eq!(
        shm.reply.as_deref(),
        Some("\x1b_Gi=33;EINVAL:unsupported transmission medium\x1b\\")
    );
    // No id, no answer.
    assert_eq!(
        run(&mut store, "Ga=q,s=1,v=1,f=24;AAAA", &at(0, 0)).reply,
        None
    );
}

#[test]
fn numbers_get_ids_and_answers_name_both() {
    let mut store = store();
    let outcome = run(&mut store, "Ga=t,I=5,s=1,v=1,f=24;AAAA", &at(0, 0));
    let reply = outcome.reply.unwrap();
    assert!(reply.starts_with("\x1b_Gi=2147483648,I=5;OK"), "{reply}");
    // Placed by number.
    let placed = run(&mut store, "Ga=p,I=5", &at(0, 0));
    assert!(placed.changed);
}

#[test]
fn sizes_from_columns_and_rows() {
    let mut store = store();
    run(&mut store, "Ga=t,i=1,s=40,v=20,f=32,o=z;", &at(0, 0));
    // o=z with no data fails later, at decoding; the size is known.
    let outcome = run(&mut store, "Ga=p,i=1,c=4", &at(0, 0));
    // 4 columns of 10 px for 40×20 px: 20 px tall, one row.
    assert_eq!(outcome.cursor_move, Some((0, 4)));
    let p = &store.layer(false, 100, 0, 24).placements[0];
    assert_eq!((p.width, p.height), (4.0, 1.0));
    let outcome = run(&mut store, "Ga=p,i=1,c=3,r=5,C=1", &at(0, 78));
    assert_eq!(outcome.cursor_move, None);
    // Past the right edge: the next line's start.
    let outcome = run(&mut store, "Ga=p,i=1,c=3,r=2", &at(0, 78));
    assert_eq!(outcome.cursor_move, Some((2, 0)));
}

#[test]
fn deletes_by_id_cell_and_screen() {
    let mut store = store();
    run(&mut store, "Ga=t,i=1,s=10,v=20,f=32,o=z;", &at(0, 0));
    run(&mut store, "Ga=p,i=1,p=1", &at(0, 0));
    run(&mut store, "Ga=p,i=1,p=2", &at(5, 10));
    run(&mut store, "Ga=p,i=1,p=3,z=-1", &at(8, 0));
    assert_eq!(store.layer(false, 100, 0, 24).placements.len(), 3);
    // The cell at column 11, row 6 (1-based).
    assert!(run(&mut store, "Ga=d,d=p,x=11,y=6", &at(0, 0)).changed);
    assert_eq!(store.layer(false, 100, 0, 24).placements.len(), 2);
    assert!(run(&mut store, "Ga=d,d=z,z=-1", &at(0, 0)).changed);
    assert!(run(&mut store, "Ga=d,d=i,i=1,p=1", &at(0, 0)).changed);
    assert!(store.layer(false, 100, 0, 24).placements.is_empty());
    // Lowercase keeps the data; uppercase frees what nothing uses.
    assert!(store.images.contains_key(&1));
    run(&mut store, "Ga=d,d=I,i=1", &at(0, 0));
    assert!(!store.images.contains_key(&1));
}

#[test]
fn delete_all_takes_the_visible_screen_only() {
    let mut store = store();
    run(&mut store, "Ga=t,i=1,s=10,v=20,f=32,o=z;", &at(0, 0));
    run(&mut store, "Ga=p,i=1", &at(0, 0));
    // Scrolled 30 lines on: the first placement is in the scrollback.
    let later = Cursor {
        top: 130,
        ..at(0, 0)
    };
    run(&mut store, "Ga=p,i=1", &later);
    run(&mut store, "Ga=d", &later);
    assert_eq!(store.placements.len(), 1);
    assert_eq!(store.placements[0].row, 100);
}

#[test]
fn virtual_placements_are_capped_and_deletes_stay_quick() {
    let mut store = store();
    run(&mut store, "Ga=t,i=9,f=24,s=1,v=1;AAAA", &at(0, 0));
    let started = std::time::Instant::now();
    for p in 1..=(MAX_PLACEMENTS as u32 * 3) {
        run(&mut store, &format!("Ga=p,U=1,i=9,p={p}"), &at(0, 0));
    }
    assert!(store.virtuals.len() <= MAX_PLACEMENTS);
    // The newest stay.
    assert!(store.virtuals.contains_key(&(9, MAX_PLACEMENTS as u32 * 3)));
    assert!(!store.virtuals.contains_key(&(9, 1)));
    // Freeing many images at once looks the placements over once.
    for i in 100..(100 + MAX_IMAGES as u32 / 2) {
        run(
            &mut store,
            &format!("Ga=t,i={i},f=24,s=1,v=1;AAAA"),
            &at(0, 0),
        );
    }
    run(&mut store, "Ga=d,d=R,x=100,y=10000", &at(0, 0));
    assert!(!store.images.contains_key(&100));
    assert!(store.images.contains_key(&9));
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn virtual_placements_keep_their_size() {
    let mut store = store();
    run(&mut store, "Ga=t,i=9,s=100,v=40,f=32,o=z;", &at(0, 0));
    let outcome = run(&mut store, "Ga=p,U=1,i=9,p=2", &at(3, 3));
    assert_eq!(outcome.cursor_move, None);
    let layer = store.layer(false, 100, 0, 24);
    assert!(layer.placements.is_empty());
    assert_eq!(layer.virtuals.get(&(9, 2)), Some(&(10, 2)));
    run(&mut store, "Ga=d,d=a", &at(0, 0));
    assert!(store
        .layer(false, 100, 0, 24)
        .virtuals
        .contains_key(&(9, 2)));
    run(&mut store, "Ga=d,d=i,i=9", &at(0, 0));
    assert!(store.layer(false, 100, 0, 24).virtuals.is_empty());
}

#[test]
fn erasing_and_trimming() {
    let mut store = store();
    run(&mut store, "Ga=t,i=1,s=10,v=20,f=32,o=z;", &at(0, 0));
    run(&mut store, "Ga=p,i=1", &at(0, 0));
    // 30 lines later the first is in the scrollback; the second is on
    // screen.
    let later = Cursor {
        top: 130,
        ..at(0, 0)
    };
    run(&mut store, "Ga=p,i=1", &Cursor { line: 4, ..later });
    assert!(store.erase_screen(false, 130, 24));
    assert_eq!(store.placements.len(), 1);
    // The scrollback (130 lines) goes: so does its placement, and the
    // base moves so the screen keeps its anchors.
    run(&mut store, "Ga=p,i=1", &Cursor { line: 2, ..later });
    assert!(store.erase_scrollback(130, 130));
    assert_eq!(store.placements.len(), 1);
    assert_eq!(store.row_base(), 130);
    // Lines leaving the top of the scrollback take what's on them.
    assert!(store.trim(5));
    assert!(store.placements.is_empty());
}

#[test]
fn alternate_screen_placements_stay_apart() {
    let mut store = store();
    run(&mut store, "Ga=t,i=1,s=10,v=20,f=32,o=z;", &at(0, 0));
    let alt = Cursor {
        alt: true,
        top: 0,
        ..at(1, 1)
    };
    run(&mut store, "Ga=p,i=1", &alt);
    run(&mut store, "Ga=p,i=1", &at(1, 1));
    assert_eq!(store.layer(true, 0, 0, 24).placements.len(), 1);
    assert_eq!(store.layer(false, 100, 0, 24).placements.len(), 1);
    assert!(store.clear_alt());
    assert!(store.layer(true, 0, 0, 24).placements.is_empty());
    assert_eq!(store.layer(false, 100, 0, 24).placements.len(), 1);
}

#[test]
fn retransmitting_an_id_replaces_it() {
    let mut store = store();
    run(
        &mut store,
        &format!("Ga=T,f=100,i=4;{}", png_base64(2, 2)),
        &at(0, 0),
    );
    let first = decoded(&store, 4).serial;
    run(
        &mut store,
        &format!("Ga=t,f=100,i=4;{}", png_base64(3, 3)),
        &at(0, 0),
    );
    let second = decoded(&store, 4);
    assert_ne!(first, second.serial);
    assert_eq!(second.width, 3);
    // Its old placement went with the old data.
    assert!(store.layer(false, 100, 0, 24).placements.is_empty());
}

#[test]
fn refuses_oversized_and_malformed_images() {
    let mut store = store();
    let big = run(&mut store, "Ga=t,i=1,s=20000,v=1,f=32,o=z;", &at(0, 0));
    assert_eq!(
        big.reply.as_deref(),
        Some("\x1b_Gi=1;EINVAL:image too large\x1b\\")
    );
    let short = run(&mut store, "Ga=t,i=2,s=2,v=2,f=32;AAAA", &at(0, 0));
    assert_eq!(
        short.reply.as_deref(),
        Some("\x1b_Gi=2;ENODATA:insufficient image data\x1b\\")
    );
    let bad = run(&mut store, "Ga=t,i=3,f=100;AAAA", &at(0, 0));
    assert_eq!(
        bad.reply.as_deref(),
        Some("\x1b_Gi=3;EBADPNG:not a PNG\x1b\\")
    );
}

#[test]
fn named_files_must_be_pngs_and_are_never_answered() {
    let dir = std::env::temp_dir();
    let png_path = dir.join(format!("impulse-named-{}.png", std::process::id()));
    std::fs::write(&png_path, png(3, 2, &[9; 24])).unwrap();
    let text_path = dir.join(format!("impulse-named-{}.txt", std::process::id()));
    std::fs::write(&text_path, "not a picture").unwrap();
    let mut store = store();
    let send = |store: &mut ImageStore, id: u32, path: &str| {
        let apc = format!("Ga=T,t=f,f=100,i={id};{}", BASE64.encode(path));
        run(store, &apc, &at(0, 0))
    };
    let shown = send(&mut store, 1, png_path.to_str().unwrap());
    assert_eq!(shown.reply, None, "not even an OK");
    assert_eq!(shown.cursor_move, None, "nor a move that tells its size");
    assert!(shown.changed);
    assert_eq!(decoded(&store, 1).width, 3);
    assert!(png_path.exists(), "the program's own file stays");
    for (id, path) in [
        (2, text_path.to_str().unwrap()),
        (3, "/proc/self/status"),
        (4, "/nope"),
    ] {
        let refused = send(&mut store, id, path);
        assert_eq!(refused, Outcome::default(), "{path}");
    }
    // Raw formats aren't read from named files at all.
    let raw = format!(
        "Ga=t,t=f,f=24,s=1,v=1,i=5;{}",
        BASE64.encode(text_path.to_str().unwrap())
    );
    assert_eq!(run(&mut store, &raw, &at(0, 0)), Outcome::default());
    // Placing them later tells nothing either: not whether the file was
    // read, nor its size (a placement past its width).
    for id in [1, 2, 4] {
        for apc in [format!("Ga=p,U=1,i={id}"), format!("Ga=p,i={id},x=100000")] {
            assert_eq!(run(&mut store, &apc, &at(0, 0)).reply, None, "{apc}");
        }
        let placed = run(&mut store, &format!("Ga=p,i={id}"), &at(0, 0));
        assert_eq!(placed.cursor_move, None, "{id}");
    }
    // An image sent in the sequence itself still answers.
    let direct = format!("Ga=t,f=100,i=9;{}", png_base64(3, 2));
    run(&mut store, &direct, &at(0, 0));
    assert!(run(&mut store, "Ga=p,U=1,i=9", &at(0, 0)).reply.is_some());
    let _ = std::fs::remove_file(&png_path);
    let _ = std::fs::remove_file(&text_path);
}

#[test]
fn temporary_files_must_be_named_for_the_protocol() {
    let dir = std::env::temp_dir();
    let wrong = dir.join(format!("impulse-test-{}.png", std::process::id()));
    std::fs::write(&wrong, png(1, 1, &[0, 0, 0, 255])).unwrap();
    let path = BASE64.encode(wrong.to_str().unwrap());
    let mut store = store();
    let refused = run(&mut store, &format!("Ga=t,t=t,f=100,i=1;{path}"), &at(0, 0));
    assert!(refused.reply.unwrap().contains("EPERM"));
    assert!(wrong.exists(), "a file it may not read isn't deleted");
    let _ = std::fs::remove_file(&wrong);

    let right = dir.join(format!("tty-graphics-protocol-{}.png", std::process::id()));
    std::fs::write(&right, png(1, 1, &[0, 0, 0, 255])).unwrap();
    let path = BASE64.encode(right.to_str().unwrap());
    let taken = run(&mut store, &format!("Ga=t,t=t,f=100,i=2;{path}"), &at(0, 0));
    assert_eq!(taken.reply.as_deref(), Some("\x1b_Gi=2;OK\x1b\\"));
    assert!(!right.exists(), "read and deleted");
}
