// The entries of `by_hash::CUBE_ARRAYS`: data only, read by the code there (which says what an
// entry means); not part of the translator's identity (`crate::sources`): each program's cache
// key takes what applies to it (`crate::emit::rules_for`).
//
// The container's hash and the byte offset of the `image_sample_lz` that reads the far lamps'
// light profile: its third coordinate is the face plus 8 times the profile, and the title binds a
// cube array there.
&[
    // PSPointLight, PSCapsuleLight: on surfaces.
    (0x55e5_2a40_b5d7_9b20, 0x1600),
    (0xa885_ba5d_98ce_46bf, 0x1720),
    // PSPointLightAtmosphericVolumetric, PSCapsuleLightAtmosphericVolumetric: in mist.
    (0x5d43_8990_2b7a_1230, 0x1844),
    (0x84d6_9062_8d0f_4d29, 0x195c),
    // PSPointLightUnderwaterVolumetric, PSCapsuleLightUnderwaterVolumetric.
    (0x3418_d12b_aef0_2f3c, 0x08cc),
    (0x9ef4_880c_6edb_2123, 0x0adc),
]
