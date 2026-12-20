//! The shader cache's entries as `cached` makes and reads them.

use super::*;
use std::sync::atomic::AtomicUsize;

#[test]
fn linked_mesh_keys_tell_pixel_programs_and_depth_only_apart() {
    let rules = [0; 32];
    assert_ne!(mesh_rules(&rules, None), mesh_rules(&rules, Some(&[])));
    assert_ne!(mesh_rules(&rules, Some(b"ps")), mesh_rules(&rules, Some(b"quad")));
    assert_ne!(mesh_rules(&rules, Some(b"ps")), mesh_rules(&[1; 32], Some(b"ps")));
    // Each its own entry, apart from the standalone translations.
    let ids = [PLAIN, QUAD, LINKED_MESH, LINKED_PIXEL, LINKED_PIXEL_QUAD];
    for (i, a) in ids.iter().enumerate() {
        for b in &ids[i + 1..] {
            assert_ne!(
                key_of(a, &[0; 32], false, false, &rules, b"x"),
                key_of(b, &[0; 32], false, false, &rules, b"x")
            );
        }
    }
}

fn shader(tag: u8) -> HostShader {
    HostShader {
        stage: HwStage::Ps,
        dxil: vec![tag; 37],
        user_data: vec![UserData { index: 3, slot: 1, root: RootType::Other(9), dword: 2 }],
        samplers: vec![[1, 2, 3, 4]],
        static_samplers: vec![StaticSampler {
            filter: 0x15,
            address: [1, 2, 3],
            mip_lod_bias: -0.5,
            max_anisotropy: 16,
            comparison: 4,
            border: 1,
            min_lod: 0.0,
            max_lod: 13.0,
        }],
        root_cbvs: vec![1, 4],
        root_srvs: vec![2],
        root_uavs: vec![],
        root_indexed_views: vec![RootIndexedView {
            table_slot: 5,
            constant_slot: 6,
            constant_dword: 7,
            byte_offset: 8,
            shift: 3,
        }],
        half_views: vec![(2, 9)],
        half_accesses: 4,
        lds_meetings: [1, 2],
        constant_reads: vec![(1, 2, 3, 4)],
        slot_views: vec![(3, palmline_shader::emit::EVERY_ENTRY)],
    }
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(label: &str) -> Dir {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    Dir(std::env::temp_dir().join(format!("palmline-shader-cache-{label}-{}-{n}", std::process::id())))
}

#[test]
fn an_entry_reads_back_as_the_translation_was_made() {
    let made = shader(7);
    assert_eq!(decode(&encode(&made)), Some(made));
}

/// A miss hands the translation back as made and keeps it; the next look-up, in this run
/// or the next, reads it without translating; an entry written by the synced path of
/// earlier builds (no check of its bytes) is read as before; the key is the one an input of
/// all its parts joined has.
#[test]
fn cached_translates_once_and_reads_framed_and_earlier_entries() {
    let root = dir("cached");
    let cache = Cache::open(&root.0).unwrap();
    let (build, rules) = ([1; 32], [2; 32]);
    let calls = AtomicUsize::new(0);
    let translate = |c: &[u8]| {
        calls.fetch_add(1, Ordering::Relaxed);
        Ok(shader(c[0]))
    };
    let first = cached(&cache, PLAIN, &build, true, false, &rules, b"\x05abc", translate).unwrap();
    assert_eq!(first, shader(5));
    let again = cached(&cache, PLAIN, &build, true, false, &rules, b"\x05abc", translate).unwrap();
    assert_eq!((again, calls.load(Ordering::Relaxed)), (shader(5), 1));
    cache.flush_all();
    let reopened = Cache::open(&root.0).unwrap();
    let read = cached(&reopened, PLAIN, &build, true, false, &rules, b"\x05abc", translate).unwrap();
    assert_eq!((read, calls.load(Ordering::Relaxed)), (shader(5), 1));
    // The quad mask variant is an entry of its own.
    cached(&reopened, QUAD, &build, true, false, &rules, b"\x05abc", translate).unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    // An entry as earlier builds wrote it: the encoding alone, at the key of the joined input.
    let joined = [&build[..], &[1], &[0], &rules[..], b"\x06old"].concat();
    let key = CacheKey::new(&KeyOnly(PLAIN), &joined);
    assert_eq!(key, key_of(PLAIN, &build, true, false, &rules, b"\x06old"));
    let path = reopened.path_for(&key);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, encode(&shader(9))).unwrap();
    let old = cached(&reopened, PLAIN, &build, true, false, &rules, b"\x06old", translate).unwrap();
    assert_eq!((old, calls.load(Ordering::Relaxed)), (shader(9), 2));
    assert_eq!(reopened.read(&key, decode), Some(shader(9)));
    reopened.flush_all();
}

#[test]
fn a_translation_that_fails_says_so_as_before_and_keeps_nothing() {
    let root = dir("failed");
    let cache = Cache::open(&root.0).unwrap();
    let failed = cached(&cache, PLAIN, &[0; 32], false, false, &[0; 32], b"x", |_| Err("no DXIL part".to_owned()));
    assert_eq!(failed, Err("converter shader.dxil v2: no DXIL part".to_owned()));
    assert!(!cache.contains(&key_of(PLAIN, &[0; 32], false, false, &[0; 32], b"x")));
}
