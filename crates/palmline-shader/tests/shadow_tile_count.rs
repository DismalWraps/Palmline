//! The replacements of the programs that make and use the sun shadow tile lists:
//! `eae3498e6553afa8` counts the tiles of each class, `b8f3f7979d6bbc50` writes them into
//! the room that was counted, and a tile classified differently by the two lands outside
//! its list; `191ecaed66eea3b1` reads and marks the same list.
//! `07c93bfb77fecebb` (the full shadow-ray trace) runs as two 32-lane waves per group of 64
//! and joins their ballots, lane reads, minimums and sums through group memory.

const COUNT: &str = include_str!("../../../shaders/replace/eae3498e6553afa8.compute.hlsl");
const WRITE: &str = include_str!("../../../shaders/replace/b8f3f7979d6bbc50.compute.hlsl");
const CLASSIFY: &str = include_str!("../../../shaders/replace/191ecaed66eea3b1.compute.hlsl");
const TRACE_SHADOW_RAYS: &str =
    include_str!("../../../shaders/replace/07c93bfb77fecebb.compute.hlsl");

/// The code from `uint mask` to the end of the class selection, without comments and
/// indentation.
fn classes(source: &str) -> Vec<&str> {
    let lines = code(source);
    let start = lines
        .iter()
        .position(|l| l.starts_with("uint mask = 0u;"))
        .expect("the class selection");
    let mut depth = 0i32;
    let mut end = start;
    for (i, l) in lines.iter().enumerate().skip(start + 1) {
        depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
        if depth == 0 && *l == "}" {
            end = i;
            break;
        }
    }
    assert!(end > start, "the class selection does not close");
    lines[start..=end].to_vec()
}

#[test]
fn the_count_and_the_writer_classify_alike() {
    assert_eq!(classes(COUNT), classes(WRITE));
}

#[test]
fn the_count_depends_on_no_wave_size() {
    let code: String = COUNT
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code.contains("Wave"),
        "a wave operation or WaveSize in the count"
    );
}

/// The lines of `source` without comments and indentation, empty ones left out.
fn code(source: &str) -> Vec<&str> {
    source
        .lines()
        .map(|l| l.split("//").next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .collect()
}

/// Where `block` begins in `lines` as consecutive lines, if it does.
fn find(lines: &[&str], block: &[&str]) -> Option<usize> {
    lines.windows(block.len()).position(|w| w == block)
}

/// The one line of `lines` that `is` takes; `what` names it in the failure.
fn only<'a>(lines: &[&'a str], what: &str, is: impl Fn(&str) -> bool) -> &'a str {
    let found: Vec<&str> = lines.iter().copied().filter(|l| is(l)).collect();
    assert_eq!(found.len(), 1, "one line {what}: {found:?}");
    found[0]
}

/// The one line of `lines` that begins with `start`.
fn line<'a>(lines: &[&'a str], start: &str) -> &'a str {
    only(lines, &format!("begins with {start:?}"), |l| {
        l.starts_with(start)
    })
}

/// The tile, its liveness and its word, right before the class selection.
const TILE: &[&str] = &[
    "uint gid = (group << 10u) + t;",
    "bool live = edge_x > float((gid % width) << 4u) && edge_y > float((gid / width) << 4u) \
     && gid < count;",
    "uint word = live ? words[min((count << 1u) + gid, MAX_ELEMENT)] : 0u;",
];

/// The 25 counters cleared, and every thread past the clearing before any thread adds.
const CLEARED: &[&str] = &[
    "if (t < 25u)",
    "counts[t] = 0u;",
    "GroupMemoryBarrierWithGroupSync();",
];

/// Right after the class selection: one added to the counter of each class in the tile's
/// mask (empty for a tile that is not live), then every thread past all the adds.
const ADDED: &[&str] = &[
    "[unroll]",
    "for (uint c = 0u; c < 25u; c += 1u)",
    "{",
    "if ((mask & (1u << c)) != 0u)",
    "InterlockedAdd(counts[c], 1u);",
    "}",
    "GroupMemoryBarrierWithGroupSync();",
];

/// Right after the adds: threads 0-24 store the group's totals, class c at byte
/// `group * 100 + 4 c` of table 1 +0x40, only when thread 0 is live; then the program ends.
const STORED: &[&str] = &[
    "uint gid0 = group << 10u;",
    "bool live0 = edge_x > float((gid0 % width) << 4u) && edge_y > float((gid0 / width) << 4u) \
     && gid0 < count;",
    "if (live0 && t < 25u)",
    "{",
    "uint be = list_word(table1, 64u);",
    "uint bs = view_shift(be);",
    "RWByteAddressBuffer bv = ResourceDescriptorHeap[min(be, NULL_SLOT)];",
    "uint off = group * 100u + (t << 2u);",
    "uint off_s = off + bs;",
    "bv.Store(min(off_s < bs ? off : off_s, MAX_BYTE), counts[t]);",
    "}",
    "}",
];

/// The writer fills each class's list from the totals stored here, so they must be exactly
/// the live tiles of each class in the group: each such tile adds one to its classes'
/// group-shared counters, between a barrier after the clearing and one before the store.
#[test]
fn the_count_adds_each_live_tile_to_its_classes_and_stores_the_totals() {
    let lines = code(COUNT);
    let class = classes(COUNT);
    let class_at = find(&lines, &class).expect("the class selection in the count");
    let class_end = class_at + class.len();
    let tile_at = class_at
        .checked_sub(TILE.len())
        .expect("the tile before the classes");

    assert_eq!(find(&lines, TILE), Some(tile_at), "the tile");
    let cleared = find(&lines, CLEARED).expect("the counters cleared");
    assert!(
        cleared < tile_at,
        "the counters cleared before the tile is read"
    );
    assert_eq!(find(&lines, ADDED), Some(class_end), "the adds");
    assert_eq!(
        find(&lines, STORED),
        Some(class_end + ADDED.len()),
        "the store"
    );
    assert_eq!(
        class_end + ADDED.len() + STORED.len(),
        lines.len(),
        "the store ends the program"
    );

    let counters: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.contains("counts"))
        .collect();
    assert_eq!(
        counters,
        [
            "groupshared uint counts[25];",
            "counts[t] = 0u;",
            "InterlockedAdd(counts[c], 1u);",
            "bv.Store(min(off_s < bs ? off : off_s, MAX_BYTE), counts[t]);",
        ],
        "the counters are used only to clear, add and store"
    );

    // The blocks can fail to match: the writer counts by waves, not with these adds.
    assert_eq!(find(&code(WRITE), ADDED), None);
}

/// The count and the writer must run on the same groups of the same tiles and read the same
/// word through the same constants, tiles in a row included, or a tile is counted in one
/// class or group and listed in another: the same interface, helpers and bounds, the same
/// group, tables, constants, picture edges and word.
#[test]
fn the_count_and_the_writer_read_the_tile_alike() {
    let count = code(COUNT);
    let write = code(WRITE);
    for start in [
        "cbuffer UserData",
        "ByteAddressBuffer table_lists",
        "ByteAddressBuffer view_shifts",
        "static const uint MAX_BYTE",
        "static const uint MAX_ELEMENT",
        "uint list_word(",
        "uint view_shift(",
        "[numthreads(",
        "uint4 u =",
        "uint table0 =",
        "uint table1 =",
        "uint group =",
        "uint ce =",
        "bool ce_heap =",
        "ByteAddressBuffer cv =",
        "uint4 k =",
        "uint count =",
        "uint width =",
        "uint se =",
        "uint ss =",
        "ByteAddressBuffer sv =",
        "float edge_x =",
        "float edge_y =",
    ] {
        assert_eq!(line(&count, start), line(&write, start), "{start}");
    }

    // The words are an R32_UINT view: both programs declare it RWBuffer<uint> and read the word
    // as it stands, with no asuint and no float4 view (README "Descriptors").
    for (name, lines) in [("count", &count), ("writer", &write)] {
        assert_eq!(
            line(lines, "RWBuffer<"),
            "RWBuffer<uint> words = ResourceDescriptorHeap[min(list_word(table0, 1920u), NULL_SLOT)];",
            "the {name}'s view of the tile words"
        );
        assert_eq!(
            word_read(lines),
            "words[min((count << 1u) + gid, MAX_ELEMENT)]",
            "the {name}'s read of the tile word"
        );
        let code = lines.join("\n");
        assert!(
            !code.contains("asuint("),
            "the {name} reads the words through asuint"
        );
        assert!(!code.contains("float4"), "the {name} has a float4 view");
    }
    // The writer also stores the packed word through the same view, as it is.
    assert_eq!(
        line(&write, "words[min(at, MAX_ELEMENT)]"),
        "words[min(at, MAX_ELEMENT)] = value;",
        "the writer's store of the tile word"
    );
}

/// The expression that reads the tile's word (element 2 count + gid), from `words[` to the
/// end of the expression.
fn word_read<'a>(lines: &[&'a str]) -> &'a str {
    let l = only(lines, "reads the tile's word", |l| {
        l.contains("words[min((count << 1u) + gid,")
    });
    let from = l.find("words[").expect("the read");
    let end = l
        .strip_suffix(" : 0u;")
        .or_else(|| l.strip_suffix(';'))
        .expect("the read's end");
    &l[from..end.len()]
}

/// The classifier reads and marks the same R32_UINT list the other two fill: its view is
/// `RWBuffer<uint>` and its read and store helpers move the words as they are, with no
/// `asfloat` or `asuint` (README "Descriptors"): a float view converts the packed bits.
#[test]
fn the_classifier_reads_and_marks_the_tile_list_as_unsigned_words() {
    let lines = code(CLASSIFY);
    assert_eq!(
        line(&lines, "RWBuffer<"),
        "RWBuffer<uint> heap_rwbuffer(uint i) { RWBuffer<uint> r = ResourceDescriptorHeap[i]; return r; }",
        "the classifier's view of the tile list"
    );
    assert_eq!(
        line(&lines, "uint typed_rw_x("),
        "uint typed_rw_x(uint e, uint i) { return heap_rwbuffer(min(e, NULL_SLOT))[min(i, MAX_INDEX)]; }",
        "the classifier's read of a tile word"
    );
    assert_eq!(
        line(&lines, "void typed_rw_or("),
        "void typed_rw_or(uint e, uint i, uint w) { InterlockedOr(heap_rwbuffer(min(e, NULL_SLOT))[min(i, MAX_INDEX)], w); }",
        "the classifier's atomic OR of a tile word"
    );
    let all = lines.join("\n");
    assert!(!all.contains("RWBuffer<float4>"), "a float4 typed view");
    assert!(
        !all.contains("asfloat(uint4("),
        "a word replicated into floats"
    );
}

/// The classifier may run multiple waves per tile. Every wave contributes to
/// one group-shared bit, then only thread 0 writes the global tile flag.
#[test]
fn the_classifier_synchronizes_wave_and_tile_marks() {
    let lines = code(CLASSIFY);

    let wave_accesses: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.contains("wave_flags[wave_slot]"))
        .collect();
    assert_eq!(
        wave_accesses,
        [
            "InterlockedOr(wave_flags[wave_slot], 1u);",
            "bool do_tail = !mode1 || (wave_flags[wave_slot] != 0u);",
        ],
        "wave flags are atomically accumulated and read only after synchronization"
    );

    const INITIALIZED: &[&str] = &[
        "if (gi < 8u)",
        "wave_flags[gi] = 0u;",
        "if (gi == 0u) mark_tile = 0u;",
        "GroupMemoryBarrierWithGroupSync();",
    ];
    assert!(
        find(&lines, INITIALIZED).is_some(),
        "all group-shared flags are initialized before the first barrier"
    );

    // Collapse lane-local probe results before the shared atomic: one write per wave.
    let wave_mark = find(
        &lines,
        &[
            "if (WaveActiveAnyTrue(0.0f > probe_d) && WaveIsFirstLane())",
            "InterlockedOr(wave_flags[wave_slot], 1u);",
        ],
    )
    .expect("one atomic wave mark per wave");
    let wave_read = find(
        &lines,
        &["bool do_tail = !mode1 || (wave_flags[wave_slot] != 0u);"],
    )
    .expect("the post-barrier wave read");
    let wave_barrier = lines
        .iter()
        .enumerate()
        .skip(wave_mark + 1)
        .find(|(_, line)| **line == "GroupMemoryBarrierWithGroupSync();")
        .map(|(index, _)| index)
        .expect("the barrier after all wave marks");
    assert!(
        wave_mark < wave_barrier && wave_barrier < wave_read,
        "the wave flags are synchronized before any lane reads them"
    );

    const TILE_REDUCTION: &[&str] = &[
        "if (WaveActiveAnyTrue(mark) && WaveIsFirstLane()) InterlockedOr(mark_tile, 1u);",
        "GroupMemoryBarrierWithGroupSync();",
        "if (gi == 0u && mark_tile != 0u)",
        "{",
    ];
    let tile_reduction = find(&lines, TILE_REDUCTION).expect("the synchronized tile reduction");
    let tile_store = lines
        .iter()
        .position(|line| *line == "typed_rw_or(e_0_780, i, 0x4000u);")
        .expect("the tile-flag store");
    assert!(
        tile_reduction < tile_store,
        "only thread 0 stores the tile flag after all waves have contributed"
    );
    assert_eq!(
        line(&lines, "typed_rw_or("),
        "typed_rw_or(e_0_780, i, 0x4000u);",
        "there is exactly one global tile-flag atomic OR"
    );
    assert!(
        !lines.iter().any(|line| line.contains("typed_rw_store(")),
        "no non-atomic read/modify/write remains for the global tile flag"
    );
    assert_eq!(
        line(&lines, "groupshared uint mark_tile;"),
        "groupshared uint mark_tile;",
        "the tile reduction uses group-shared storage"
    );
}

/// The full shadow-ray trace runs as two 32-lane waves per group of 64, where the console ran
/// one 64-lane wave: each wave operation the program uses for the whole group (two ballots of
/// a mark, the first live lane's values, a minimum and two sums) is taken per wave, put in group
/// memory (`_79[1136..1153]`, unused by the program) by each wave's first lane and joined after
/// a group barrier. No per-half `countbits` trick is left outside the one-lane tail.
#[test]
fn the_shadow_ray_trace_joins_both_32_lane_waves_through_group_memory() {
    let lines = code(TRACE_SHADOW_RAYS);
    assert!(
        lines.contains(&"[WaveSize(32)]") && lines.contains(&"[numthreads(64, 1, 1)]"),
        "two 32-lane waves per group of 64"
    );
    assert!(lines.contains(&"groupshared uint _79[1155];"), "group memory of 1155 words");
    assert!(
        !lines.iter().any(|l| l.contains("_14780") || l.contains("_14791")),
        "the old first-live-lane arithmetic is gone"
    );

    // The tail only the group's first lane runs.
    let tail_start = lines
        .iter()
        .position(|l| *l == "if (0u == ((_115 << 3u) + _110))")
        .expect("the first lane's tail");
    let mut depth = 0i32;
    let mut tail_end = None;
    for (i, l) in lines.iter().enumerate().skip(tail_start + 1) {
        depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
        if depth == 0 && *l == "}" {
            tail_end = Some(i);
            break;
        }
    }
    let tail_end = tail_end.expect("the end of the first lane's tail");
    for (i, l) in lines.iter().enumerate() {
        if !(tail_start..=tail_end).contains(&i) {
            assert!(!l.contains("countbits("), "a per-half count outside the tail, line {i}: {l}");
        }
    }

    let first: &[&str] = &[
        "uint4 _13674 = WaveActiveBallot(4294967295u == _13667);",
        "uint _13675 = _13674.x;",
        "bool _13676 = _150 >= 32u;",
        "if (WaveIsFirstLane())",
        "{",
        "_79[_13676 ? 1153u : 1152u] = _13675;",
        "}",
        "GroupMemoryBarrierWithGroupSync();",
        "uint _13675_lo = _13676 ? _79[1152u] : _13675;",
        "uint _13675_hi = _13676 ? _13675 : _79[1153u];",
        "bool _13684 = (_13675_lo | _13675_hi) != 0u;",
    ];
    let first_start = find(&lines, first).expect("the first join, behind one barrier");
    let first_end = first_start + first.len() - 1;

    let second_start = lines
        .iter()
        .position(|l| *l == "uint4 _14775 = WaveActiveBallot(true);")
        .expect("the second join");
    assert_eq!(
        lines.get(tail_start - 1).copied(),
        Some("GroupMemoryBarrierWithGroupSync();"),
        "a group barrier right before the first lane's tail"
    );
    let second_end = tail_start - 1;
    let second = &lines[second_start..=second_end];
    for expected in [
        "uint _lds_base1 = _13676 ? 1143u : 1136u;",
        "GroupMemoryBarrierWithGroupSync();",
        "uint _14777 = _13676 ? _79[1136u] : _14776;",
        "uint _14778 = _13676 ? _14776 : _79[1143u];",
        "uint _14792 = (_14777 != 0u) ? (_13676 ? _79[1137u] : _14790_local) : (_13676 ? _14790_local : _79[1144u]);",
        "uint _14805 = (_14777 != 0u) ? (_13676 ? _79[1138u] : _14767_local) : (_13676 ? _14767_local : _79[1145u]);",
        "uint _14819 = min(_13676 ? _79[1139u] : _14819_local, _13676 ? _14819_local : _79[1146u]);",
        "precise float _14820 = (_13676 ? asfloat(_79[1140u]) : _14820_local) + (_13676 ? _14820_local : asfloat(_79[1147u]));",
        "precise float _14821 = (_13676 ? asfloat(_79[1141u]) : _14821_local) + (_13676 ? _14821_local : asfloat(_79[1148u]));",
        "float _14836 = min(_13676 ? asfloat(_79[1142u]) : _14836_local, _13676 ? _14836_local : asfloat(_79[1149u]));",
        "uint _lds_base2 = _13676 ? 1152u : 1150u;",
        "uint _14796_lo = _13676 ? _79[1150u] : _14796;",
        "uint _14796_hi = _13676 ? _14796 : _79[1152u];",
        "uint _14809_lo = _13676 ? _79[1151u] : _14809;",
        "uint _14809_hi = _13676 ? _14809 : _79[1153u];",
        "bool _14858 = ((_14803 == 0u) && (4.0f < float(uint(_14843)))) && ((_14777 | _14778) != 0u);",
    ] {
        assert!(second.contains(&expected), "the second join lacks {expected}");
    }

    // Outside the two joins the program touches only its own words of `_79`.
    for (i, l) in lines.iter().enumerate() {
        if (first_start..=first_end).contains(&i) || (second_start..=second_end).contains(&i) {
            continue;
        }
        assert!(
            !l.contains("_lds_base1") && !l.contains("_lds_base2"),
            "a join's base outside the joins, line {i}: {l}"
        );
        let mut rest = *l;
        while let Some(at) = rest.find("_79[") {
            let after = &rest[at + 4..];
            let end = after.find(']').expect("a closing bracket");
            let index = &after[..end];
            assert!(
                matches!(index, "1155" | "1154u" | "1024u"),
                "_79[{index}] outside the joins, line {i}: {l}"
            );
            rest = &after[end + 1..];
        }
    }
}
