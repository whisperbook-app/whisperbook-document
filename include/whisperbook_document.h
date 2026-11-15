#ifndef WHISPERBOOK_DOCUMENT_H
#define WHISPERBOOK_DOCUMENT_H
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
/* Store path and invocation must be NUL-terminated UTF-8. Returned JSONL is
   library allocated. The call is synchronous and does not retain arguments. */
char *wb_document_call(const char *store_path, const char *invocation_json);
/* Optional callbacks run synchronously and serially on the calling thread.
   on_event receives progress only, borrowed UTF-8 bytes (no newline/NUL guarantee)
   valid until callback return. Returned JSONL replays identical progress plus
   artifact/terminal events in one contiguous attempt sequence. Extraction 100%
   is not book readiness. Neither callback nor user is retained; callbacks must
   not unwind/throw. NULL callbacks are allowed. Nonzero requests cancellation;
   third-party parsing/decompression remains non-preemptible. */
typedef void (*wb_document_event_cb)(void *user, const char *event_json, size_t length);
typedef int (*wb_document_cancel_cb)(void *user);
char *wb_document_call_with_events(const char *store_path, const char *invocation_json,
                                 wb_document_event_cb on_event,
                                 wb_document_cancel_cb is_cancelled, void *user);
void wb_document_free(char *result);
#ifdef __cplusplus
}
#endif
#endif
