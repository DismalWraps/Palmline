/* SPDX-License-Identifier: GPL-3.0-or-later */
/*
 * palmline_mod.h: the Palmline mod ABI, version 1.4.
 *
 * Copyright (C) 2026 the Palmline contributors.
 *
 * This program is free software: you can redistribute it and/or modify it
 * under the terms of the GNU General Public License as published by the Free
 * Software Foundation, either version 3 of the License, or (at your option)
 * any later version. See the LICENSE file beside this crate.
 *
 * A mod is a Windows DLL with one export, palmline_mod_v1. The host
 * (palmline.exe) calls it once after loading the DLL, with its function
 * table and a handle that names the mod in every call back. The mod returns
 * its own info and callbacks, or NULL to decline.
 *
 * Rules of the boundary:
 *   - Every string is UTF-8, passed as a pointer and a length. No string
 *     needs a terminating NUL, and the host never keeps a pointer it was
 *     given: it copies.
 *   - Nothing is allocated on one side and freed on the other.
 *   - Results are PlmResult: 0 is success, a negative value an error.
 *   - Minor versions only append entries to PlmHostV1. A mod built for a
 *     newer minor checks `size` before it calls an entry the host may lack
 *     (PLM_HOST_HAS below). A major version is a new export name
 *     (palmline_mod_v2); the host keeps offering v1 beside it.
 *   - Game calls (cmd_call, player_ped, entity_*, key_down) are valid only
 *     inside a callback the host runs on the game thread: a tick, an event,
 *     an action or a queued task. Elsewhere they return PLM_E_WRONG_THREAD.
 *     log, report_fault, setting_*, store_*, queue and phone_message may
 *     be called from any thread. draw (1.2), vehicle_wheels and
 *     hud_hidden (1.3) and vehicle_gears (1.4) are valid only in
 *     game-thread callbacks too.
 *   - action_register and subscribe may be called during palmline_mod_v1
 *     and inside game-thread callbacks.
 *   - If palmline_mod_v1 returns NULL, the host drops everything the mod
 *     registered and calls none of it.
 *   - After on_unload returns, the host calls nothing of the mod again.
 */
#ifndef PALMLINE_MOD_H
#define PALMLINE_MOD_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define PLM_ABI_MAJOR 1
#define PLM_ABI_MINOR 4

/* The one export, and its name for GetProcAddress. */
#define PLM_ENTRY_V1 "palmline_mod_v1"

#if defined(_WIN32)
#define PLM_EXPORT __declspec(dllexport)
#else
#define PLM_EXPORT __attribute__((visibility("default")))
#endif

/* Results. */
typedef int32_t PlmResult;
#define PLM_OK 0
#define PLM_E_UNSUPPORTED (-1)  /* not offered by this host or game build */
#define PLM_E_WRONG_THREAD (-2) /* a game call outside a game-thread callback */
#define PLM_E_GONE (-3)         /* the entity no longer exists */
#define PLM_E_BUSY (-4)         /* try again later */
#define PLM_E_ARGS (-5)         /* an argument is invalid */
#define PLM_E_TOO_SMALL (-6)    /* the output buffer is too small; *out_len holds the size needed */
#define PLM_E_NOT_FOUND (-7)    /* no such key, action or command */

/* Log levels. */
#define PLM_LOG_ERROR 1
#define PLM_LOG_WARN 2
#define PLM_LOG_INFO 3
#define PLM_LOG_DEBUG 4
#define PLM_LOG_TRACE 5

/* Events for subscribe. */
#define PLM_EVENT_TICK 1           /* once per in-game frame, on the game thread */
#define PLM_EVENT_GAME_READY 2     /* the title reached its first in-game frame */
#define PLM_EVENT_SESSION_START 3  /* a save was loaded or a new game started */
#define PLM_EVENT_SESSION_END 4
#define PLM_EVENT_MENU_OPEN 5      /* the F2 mod menu opened */
#define PLM_EVENT_MENU_CLOSE 6
#define PLM_EVENT_PLAYER_DIED 7
#define PLM_EVENT_PLAYER_SPAWNED 8
#define PLM_EVENT_VEHICLE_ENTER 9  /* a: the vehicle */
#define PLM_EVENT_VEHICLE_LEAVE 10 /* a: the vehicle */
#define PLM_EVENT_CUTSCENE_START 11
#define PLM_EVENT_CUTSCENE_END 12

/* PlmHostV1.flags */
#define PLM_HOST_GAME_API 0x1u   /* the game build was verified: game calls can work */
#define PLM_HOST_DEV_RELOAD 0x2u /* developer reload is on: the mod may be replaced while running */

/* The handle that names the mod in every call back. Opaque. */
typedef struct PlmModContext *PlmModHandle;

/* An entity handle: pool slot in the low 32 bits, generation in the high
 * 32 bits. 0 is no entity. The host checks the generation on every use. */
typedef uint64_t PlmEntity;

typedef struct PlmVec3 {
    float x;
    float y;
    float z;
} PlmVec3;

typedef struct PlmEventData {
    uint32_t size;     /* sizeof(PlmEventData) as the host built it */
    uint32_t event;    /* PLM_EVENT_* */
    uint64_t frame;    /* the host's in-game frame counter */
    float dt;          /* seconds since the previous tick */
    uint32_t reserved; /* 0 */
    uint64_t a;        /* event-specific, see PLM_EVENT_* */
    uint64_t b;        /* event-specific */
} PlmEventData;

/* 1.2: drawing. A mod hands the host a small list of shapes (draw, below)
 * once per tick; Palmline's overlay draws them over the presented frame.
 *
 * The place: the game's picture inset by 4 % at each edge (the safe area).
 * Every length is in units of the safe area's height ("u"), so a circle
 * stays round on any screen. A point is x, y in u from the anchor, right
 * and down, within plus or minus 4 u. The anchor is a point of the safe area
 * in fractions of it (0, 0 its top left, 1, 1 its bottom right), set by an
 * ANCHOR command for the shapes after it; a list starts anchored at 0, 0.
 * So a mod that draws in a corner anchors there and needs no screen size.
 * Angles are degrees, 0 straight up, clockwise.
 *
 * Shapes, by kind (the fields w, h, a, b of PlmDrawCmd):
 *   ANCHOR    x, y the anchor for the shapes after it, fractions 0 to 1;
 *             draws nothing.
 *   RECT      x, y its top left; w, h its size (u); a the corners' radius
 *             (u, 0 square); b, when above 0, an outline that thick (u).
 *   ARC       x, y the middle; w the outer radius (u), h the thickness (u;
 *             at least w: a disc or a pie); a the start angle, b the sweep
 *             (degrees; 360 or more a whole ring, below 0 the other way).
 *   LINE      x, y one end; w, h the other end, from it (u); a the
 *             thickness (u).
 *   TRIANGLE  x, y the first corner; w, h and a, b the other two, from it (u).
 *   TEXT      x, y where it stands (by the flags' alignment); w its size
 *             (u, the height of a line); text, text_len in the text buffer.
 * The colour is 0xRRGGBBAA, the alpha its opacity. Later shapes are drawn
 * over earlier ones.
 *
 * The host checks every value: a list with an unknown kind, a number that is
 * not finite or out of range, a text outside the buffer or not UTF-8 is
 * refused whole (PLM_E_ARGS), as is one of more than PLM_DRAW_MAX_CMDS shapes
 * or PLM_DRAW_MAX_TEXT bytes of text. An empty list takes the mod's shapes
 * away. A list stays shown while the mod sends one each tick: the host takes
 * it away two ticks after the last, and the overlay hides it while the game
 * does not tick (its pause menu, the map, a loading screen) and while F1, F2
 * or another menu over the game is open. */
#define PLM_DRAW_RECT 1
#define PLM_DRAW_ARC 2
#define PLM_DRAW_LINE 3
#define PLM_DRAW_TRIANGLE 4
#define PLM_DRAW_TEXT 5
#define PLM_DRAW_ANCHOR 6

/* PlmDrawCmd.flags */
#define PLM_DRAW_ALIGN_LEFT 0x0u   /* TEXT: x is its left edge */
#define PLM_DRAW_ALIGN_CENTER 0x1u /* TEXT: x is its middle */
#define PLM_DRAW_ALIGN_RIGHT 0x2u  /* TEXT: x is its right edge */
#define PLM_DRAW_BOLD 0x4u         /* TEXT: the narrow heavy face of the game's headings */
#define PLM_DRAW_ROUND 0x8u        /* ARC, LINE: round ends */
#define PLM_DRAW_TOP 0x10u         /* TEXT: y is its top (else its middle) */
#define PLM_DRAW_BOTTOM 0x20u      /* TEXT: y is its bottom */

#define PLM_DRAW_MAX_CMDS 256
#define PLM_DRAW_MAX_TEXT 4096     /* bytes of text in one list */
#define PLM_DRAW_MAX_TEXT_LEN 128  /* bytes of one TEXT */

/* 1.3: a vehicle's wheels as the title holds them (vehicle_wheels, below),
 * by _IS_VEHICLE_TYRE_BURST's numbers: front left, front right, middle left,
 * middle right, rear left, rear right. */
#define PLM_WHEELS_MAX 6
#define PLM_WHEEL_PRESENT 0x1u /* the title's wheel lookup finds the wheel */
#define PLM_WHEEL_TYRE 0x2u    /* tyre_health and tyre_max were read */
#define PLM_WHEEL_DAMAGE 0x4u  /* 1.4: damage was read (a 1.3 host leaves it 0) */

typedef struct PlmWheel {
    uint32_t flags;    /* PLM_WHEEL_* */
    float tyre_health; /* the tyre's health now: 0 flat, tyre_max sound */
    float tyre_max;    /* the tyre's health when sound */
    float damage;      /* 1.4: the wheel's own damage, 0 sound to 1 worst: the
                        * larger of how bent it is and how much of its health
                        * it lost; 0 before 1.4 */
} PlmWheel;

typedef struct PlmWheels {
    uint32_t size;  /* in: sizeof(PlmWheels) as the mod built it */
    uint32_t count; /* out: how many of wheel the host filled */
    PlmWheel wheel[PLM_WHEELS_MAX];
} PlmWheels;

/* 1.4: a vehicle's gear as its gearbox holds it (vehicle_gears, below). A
 * gear is numbered as a driver counts it: -1 reverse, 0 neither (no gear of
 * the gearbox's own drives), 1 to gears forward. */
typedef struct PlmGears {
    uint32_t size;  /* in: sizeof(PlmGears) as the mod built it */
    int32_t gear;   /* out: the gear now */
    int32_t next;   /* out: the gear it shifts to; gear when it does not shift */
    uint32_t gears; /* out: how many forward gears the gearbox has */
} PlmGears;

/* 1.3: why the game's HUD is away now (hud_hidden, below); 0: it is shown. */
#define PLM_HUD_MENU 0x1u      /* a menu of Palmline's (F1, F2, F8) is open */
#define PLM_HUD_PAUSED 0x2u    /* the game's clock stands while it ticks: its pause menu, its map */
#define PLM_HUD_CINEMATIC 0x4u /* the cinematic camera renders */
#define PLM_HUD_CAMERA 0x8u    /* the gameplay camera does not render: a cut scene, a scripted camera */
#define PLM_HUD_FADED 0x10u    /* the screen is faded or fading out */
#define PLM_HUD_SWITCH 0x20u   /* a switch between characters is in progress */
#define PLM_HUD_LOADING 0x40u  /* a loading screen is up */

typedef struct PlmDrawCmd {
    uint32_t kind;     /* PLM_DRAW_RECT ... PLM_DRAW_ANCHOR */
    uint32_t rgba;     /* 0xRRGGBBAA */
    float x;
    float y;
    float w;
    float h;
    float a;
    float b;
    uint32_t text;     /* TEXT: the offset of its bytes in the text buffer */
    uint32_t text_len; /* TEXT: how many */
    uint32_t flags;    /* PLM_DRAW_* flags */
    uint32_t reserved; /* 0 */
} PlmDrawCmd;

typedef void (*PlmEventFn)(void *user, const PlmEventData *data);
typedef void (*PlmActionFn)(void *user);
typedef void (*PlmTaskFn)(void *user);
typedef void (*PlmUnloadFn)(void *user);

/* What the host offers. Version 1.0 has every entry up to key_down, 1.1 also
 * phone_message, 1.2 also draw, 1.3 also vehicle_wheels and hud_hidden, 1.4
 * also vehicle_gears. */
typedef struct PlmHostV1 {
    uint32_t size;      /* sizeof(PlmHostV1) as the host built it */
    uint16_t abi_major; /* PLM_ABI_MAJOR of the host */
    uint16_t abi_minor; /* PLM_ABI_MINOR of the host */
    uint32_t flags;     /* PLM_HOST_* */
    uint32_t reserved0; /* 0 */
    const char *palmline_version; /* UTF-8 */
    size_t palmline_version_len;
    uint8_t game_blake3[32]; /* BLAKE3 of the game executable; all zero when unknown */

    /* Log: logs\mods\<id>.log and Palmline's log. */
    void (*log)(PlmModHandle self, int32_t level, const char *text, size_t len);
    /* The mod hit a fault it cannot recover from (a Rust panic): the host
     * logs the text, calls none of its callbacks again this session (not
     * on_unload either) and releases its input holds. */
    void (*report_fault)(PlmModHandle self, const char *text, size_t len);

    /* Settings: mods\<id>\settings.toml. Values are strings. */
    PlmResult (*setting_get)(PlmModHandle self, const char *key, size_t key_len,
                             char *out, size_t out_cap, size_t *out_len);
    PlmResult (*setting_set)(PlmModHandle self, const char *key, size_t key_len,
                             const char *value, size_t value_len);

    /* Storage: mods\<id>\store\. Keys are a-z 0-9 _ - . (at most 64). */
    PlmResult (*store_get)(PlmModHandle self, const char *key, size_t key_len,
                           uint8_t *out, size_t out_cap, size_t *out_len);
    PlmResult (*store_put)(PlmModHandle self, const char *key, size_t key_len,
                           const uint8_t *data, size_t len);
    PlmResult (*store_remove)(PlmModHandle self, const char *key, size_t key_len);

    /* Actions: bindable to an Alt+Num slot and shown in the F2 menu. */
    PlmResult (*action_register)(PlmModHandle self, const char *id, size_t id_len,
                                 const char *label, size_t label_len,
                                 PlmActionFn fn, void *user);
    /* Events: fn runs on the game thread. */
    PlmResult (*subscribe)(PlmModHandle self, uint32_t event, PlmEventFn fn, void *user);
    /* Runs fn once on the game thread, at the next tick. Any thread. */
    PlmResult (*queue)(PlmModHandle self, PlmTaskFn fn, void *user);

    /* Game: a script command of the host's verified table, by hash. Up to
     * 32 arguments and 8 results of 8 bytes each. Any other hash returns
     * PLM_E_UNSUPPORTED. */
    PlmResult (*cmd_call)(PlmModHandle self, uint64_t hash,
                          const uint64_t *args, size_t n_args,
                          uint64_t *out, size_t n_out);
    PlmResult (*player_ped)(PlmModHandle self, PlmEntity *out);
    PlmResult (*entity_position)(PlmModHandle self, PlmEntity entity, PlmVec3 *out);
    PlmResult (*entity_set_position)(PlmModHandle self, PlmEntity entity, const PlmVec3 *pos);

    /* Input: whether a key (Windows virtual-key code) is down. */
    PlmResult (*key_down)(PlmModHandle self, uint32_t vk, uint8_t *out_down);

    /* 1.1. A message in the game's own notice: who it is from (at most 48
     * characters shown), the text (at most 240), the game's 64-bit picture
     * hash (0: the host's default). Queued (at most 16 waiting) and shown at
     * a later game tick; PLM_E_BUSY when the queue is full, PLM_E_UNSUPPORTED
     * on a game build where the notice is not known. Any thread. */
    PlmResult (*phone_message)(PlmModHandle self, const char *from, size_t from_len,
                               const char *text, size_t text_len, uint64_t picture);

    /* 1.2. The mod's shapes over the game from now on, in place of those it
     * sent before (see PLM_DRAW_* above): n_cmds of them, and the text they
     * name in text, text_len. The host copies both. Only in game-thread
     * callbacks (else PLM_E_WRONG_THREAD); PLM_E_UNSUPPORTED where nothing
     * can be drawn. */
    PlmResult (*draw)(PlmModHandle self, const PlmDrawCmd *cmds, size_t n_cmds,
                      const char *text, size_t text_len);

    /* 1.3. The wheels of vehicle (the game's two-slot handle, as cmd_call
     * takes it) as the title holds them, read where the title's own commands
     * read them. PLM_E_GONE when the handle names no vehicle now;
     * PLM_E_UNSUPPORTED on a game build where the reads are not verified.
     * Only in game-thread callbacks. */
    PlmResult (*vehicle_wheels)(PlmModHandle self, const uint64_t *vehicle, PlmWheels *out);
    /* 1.3. Why the game's HUD is away now (PLM_HUD_*; 0: it is shown). Only
     * in game-thread callbacks. */
    PlmResult (*hud_hidden)(PlmModHandle self, uint32_t *out);

    /* 1.4. The gear of vehicle (as vehicle_wheels takes it) as its gearbox
     * holds it. PLM_E_GONE when the handle names no vehicle now;
     * PLM_E_UNSUPPORTED on a game build where the read is not verified, for
     * a vehicle without a gearbox, or when the gearbox's numbers are not a
     * gearbox's. Only in game-thread callbacks. */
    PlmResult (*vehicle_gears)(PlmModHandle self, const uint64_t *vehicle, PlmGears *out);
} PlmHostV1;

/* Whether the host's table reaches the entry `field` (for entries a later
 * minor version appended). */
#define PLM_HOST_HAS(host, field) \
    ((host)->size >= offsetof(PlmHostV1, field) + sizeof((host)->field))

/* What the mod returns. It must stay valid until on_unload returns. */
typedef struct PlmModV1 {
    uint32_t size;      /* sizeof(PlmModV1) as the mod built it */
    uint16_t abi_major; /* PLM_ABI_MAJOR the mod was built against */
    uint16_t abi_minor; /* PLM_ABI_MINOR the mod was built against */
    const char *id;     /* = the id in mod.toml */
    size_t id_len;
    const char *version; /* = the version in mod.toml */
    size_t version_len;
    PlmUnloadFn on_unload; /* may be NULL */
    void *user;            /* passed to on_unload */
} PlmModV1;

typedef const PlmModV1 *(*PlmModEntryV1)(const PlmHostV1 *host, PlmModHandle self);

/* Declare the entry in a mod:
 *   PLM_EXPORT const PlmModV1 *palmline_mod_v1(const PlmHostV1 *host, PlmModHandle self);
 */

#ifdef __cplusplus
}
#endif

#endif /* PALMLINE_MOD_H */
