#ifndef WHISPERBOOK_DOCUMENT_H
#define WHISPERBOOK_DOCUMENT_H
#ifdef __cplusplus
extern "C" {
#endif
/* Store path and invocation must be NUL-terminated UTF-8. Returned JSONL is
   library allocated. The call is synchronous and does not retain arguments. */
char *wb_document_call(const char *store_path, const char *invocation_json);
void wb_document_free(char *result);
#ifdef __cplusplus
}
#endif
#endif
