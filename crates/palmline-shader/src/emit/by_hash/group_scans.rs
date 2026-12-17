// The entries of `by_hash::GROUP_SCANS`: data only, read by the code there (which says what an
// entry means); not part of the translator's identity (`crate::sources`): each program's cache
// key takes what applies to it (`crate::emit::rules_for`).
&[
    // CS_SortRayTiles, the radix sort of the ray tracing tile list (640 dwords of LDS). Its
    // histogram is counted in four loops each lane leaves on its own (`ds_add_u32`,
    // `ds_add_rtn_u32` in them), then scanned with wave prefix sums behind a barrier; its
    // group-indexed LDS addresses (from the group id) reach past the 640 dwords for the last
    // groups. Run as host waves of 32 the waves leave the loops after different numbers of
    // rounds and the scan sums host waves, not the console's wave: tiles drop out of the list.
    0xa1bf_269d_5b19_f025,
    // The second radix sort pass of the same family (640 dwords of LDS), with the same lane
    // loops, the same scan behind them and the same group-indexed addresses.
    0xb131_7a69_b110_72be,
]
