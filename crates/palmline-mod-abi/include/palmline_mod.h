/* SPDX-License-Identifier: GPL-3.0-or-later */
/*
 * palmline_mod.h: the Palmline mod ABI, version 1.1.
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
 *     be called from any thread.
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
#define PLM_ABI_MINOR 1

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

typedef void (*PlmEventFn)(void *user, const PlmEventData *data);
typedef void (*PlmActionFn)(void *user);
typedef void (*PlmTaskFn)(void *user);
typedef void (*PlmUnloadFn)(void *user);

/* What the host offers. Version 1.0 has every entry up to key_down, 1.1 also
 * phone_message. */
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
