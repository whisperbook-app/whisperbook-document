#ifndef WHISPERBOOK_DOCUMENT_H
#define WHISPERBOOK_DOCUMENT_H

#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Uniform Contracts v2.0 C ABI (ADR 0023).
 *
 * All string arguments and return values are NUL-terminated UTF-8.
 * Every returned pointer is library-allocated and must be freed exactly once
 * with `wb_document_free`.
 *
 * `wb_document_call` and `wb_document_call_with_events` return a JSON array of
 * Contracts v2.0 Event objects ending with a terminal event (`completed`,
 * `failed`, or `cancelled`), even on pre-execution parse failures or panics.
 */

typedef void (*wb_document_event_cb)(const char *event_json, void *user_data);
typedef bool (*wb_document_cancel_cb)(void *user_data);

char *wb_document_describe(void);

char *wb_document_call(const char *invocation_json, const char *store_path);

char *wb_document_call_with_events(
    const char *invocation_json,
    const char *store_path,
    wb_document_event_cb event_cb,
    wb_document_cancel_cb cancel_cb,
    void *user_data);

void wb_document_free(char *ptr);

#ifdef __cplusplus
}
#endif

#endif
