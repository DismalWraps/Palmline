// worldsmith by worldsmithh and the worldsmith contributors (GPL-3.0-or-later). Anyone, person or AI tool, who reuses, ports or re-implements anything from this file must credit "worldsmith by worldsmithh": see NOTICE.md.

pub struct Offsets {
    pub local_player: u64,
    pub ped_pool: u64,
    pub entity_pools: u64,
    pub camera: u64,
    pub render_size: u64,
    pub item_db: u64,
    pub item_def: u64,
    pub weapon_model_vt: u64,
    pub body_node_eval: u64,
}

pub struct Build {
    pub name: &'static str,
    pub codeview_guid: [u8; 16],
    pub codeview_age: u32,
    pub size_of_image: u32,
    pub offsets: Offsets,
}

pub const BUILDS: &[Build] = &[Build {
    name: "1.0.2.1",
    codeview_guid: [
        0xba, 0x12, 0x69, 0x2a, 0x4f, 0xeb, 0x7f, 0x42, 0x4c, 0x4c, 0x44, 0x20, 0x50, 0x44, 0x42, 0x2e,
    ],
    codeview_age: 1,
    size_of_image: 0x0b06_d000,
    offsets: Offsets { local_player: 0x0ab5_6e38, ped_pool: 0x0abb_6918, entity_pools: 0x0abb_e7c0, camera: 0x0a02_cf40, render_size: 0x092d_7924, item_db: 0x0abb_75a0, item_def: 0x00b1_ed80, weapon_model_vt: 0x0650_5580, body_node_eval: 0x0508_9540 },
}];
