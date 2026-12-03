/*
 * corridor's C ABI, version 1: what a library endpoint exports for corridor's bridge to load (design §3.4).
 *
 * A Rust app writes `corridor::remote::export!(Protocol, handler)` instead, which generates these functions; this
 * header is for a library in another language, and is the contract both follow.
 *
 * The bridge loads the library once per connection, in its own process, as the SSH user, and never unloads it. It
 * calls corridor_abi_version first and calls nothing else unless that returns CORRIDOR_ABI_VERSION. Requests,
 * replies and events are JSON, as the app's protocol serializes them; bytes-stream data is raw.
 */

#ifndef CORRIDOR_H
#define CORRIDOR_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* The version these declarations describe. */
#define CORRIDOR_ABI_VERSION 1

/* A stream's kind, corridor_open's first argument. */
#define CORRIDOR_CALL 1      /* one reply */
#define CORRIDOR_SUBSCRIBE 2 /* events until either side ends it */
#define CORRIDOR_BYTES 3     /* data, under the client's flow control */

/* What corridor_next returns. */
#define CORRIDOR_END 0   /* the stream is done; no buffer */
#define CORRIDOR_REPLY 1 /* a call's reply, JSON; the call is done */
#define CORRIDOR_EVENT 2 /* a subscription's event, JSON */
#define CORRIDOR_DATA 3  /* a piece of a bytes stream's data */
#define CORRIDOR_ERROR 4 /* {"code": "...", "message": "...", "retryable": false}; the stream is done */

/* A stream the library opened. Opaque to the bridge. */
typedef struct corridor_stream corridor_stream;

/* Returns CORRIDOR_ABI_VERSION. Present in every version of the ABI, with this signature. */
uint32_t corridor_abi_version(void);

/*
 * The app the library serves, as JSON: {"name": "<protocol NAME>", "version": <protocol VERSION>}. Writes its length
 * to *len and returns the bytes, which the library keeps for as long as it is loaded (the bridge doesn't free them).
 * The client checks it, as it checks a socket endpoint's HELLO.
 */
const uint8_t *corridor_app(size_t *len);

/*
 * Opens a stream of `kind` with `len` bytes of JSON at `request` (null when len is 0), which stay valid only until
 * this returns. Returns at once: the work happens behind the stream, and its failures come from corridor_next as
 * CORRIDOR_ERROR (a request that doesn't decode is "bad_request"). Null only when no stream could be made at all.
 */
corridor_stream *corridor_open(uint32_t kind, const uint8_t *request, size_t len);

/*
 * Blocks until the stream's next item and returns its kind; writes its buffer to *data and its length to *len (null
 * and 0 when it has none). Each buffer is the bridge's until it gives it to corridor_free.
 *
 * - A call gives CORRIDOR_REPLY or CORRIDOR_ERROR.
 * - A subscription gives CORRIDOR_EVENTs, then CORRIDOR_END or CORRIDOR_ERROR.
 * - A bytes stream gives CORRIDOR_DATAs, then CORRIDOR_END or CORRIDOR_ERROR. The bridge calls again only when the
 *   client has credit, so a library that produces faster waits, which is its flow control.
 *
 * The bridge calls it from one thread at a time per stream (threads of its own, which may block), and not again
 * after CORRIDOR_END or CORRIDOR_ERROR. A reply or an event is at most 4 MiB.
 */
int32_t corridor_next(corridor_stream *stream, uint8_t **data, size_t *len);

/*
 * Cancels the stream: the client canceled it, or the connection is gone. Any thread, any time before
 * corridor_close, also while corridor_next blocks on the stream, which must then return soon (CORRIDOR_END).
 */
void corridor_cancel(corridor_stream *stream);

/* Frees the stream. Called once, when no corridor_next runs on it. */
void corridor_close(corridor_stream *stream);

/* Frees a buffer corridor_next gave, with the length it gave. Called once per non-null buffer. */
void corridor_free(uint8_t *data, size_t len);

#ifdef __cplusplus
}
#endif

#endif /* CORRIDOR_H */
