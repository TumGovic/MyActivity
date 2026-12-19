/* This Source Code Form is subject to the Mozilla Public License, v. 2.0.
 * If a copy of the MPL was not distributed with this file, You can obtain
 * one at https://mozilla.org/MPL/2.0/. */

#include <stdint.h>
#include <stddef.h>
#define DISCORD_API
#include "cdiscord.h"

#define SDK_CALLS(X) \
    X(Discord_ResetCallbacks) \
    X(Discord_RunCallbacks) \
    X(Discord_Client_GetDefaultPresenceScopes) \
    X(Discord_Free) \
    X(Discord_Client_Init) \
    X(Discord_Client_Drop) \
    X(Discord_Client_SetApplicationId) \
    X(Discord_Client_CreateAuthorizationCodeVerifier) \
    X(Discord_AuthorizationCodeVerifier_Challenge) \
    X(Discord_AuthorizationCodeVerifier_Verifier) \
    X(Discord_AuthorizationCodeVerifier_Drop) \
    X(Discord_AuthorizationCodeChallenge_Drop) \
    X(Discord_AuthorizationArgs_Init) \
    X(Discord_AuthorizationArgs_Drop) \
    X(Discord_AuthorizationArgs_SetClientId) \
    X(Discord_AuthorizationArgs_SetCodeChallenge) \
    X(Discord_AuthorizationArgs_SetScopes) \
    X(Discord_Client_Authorize) \
    X(Discord_Client_GetToken) \
    X(Discord_Client_UpdateToken) \
    X(Discord_Client_Connect) \
    X(Discord_Client_Disconnect) \
    X(Discord_Client_GetStatus) \
    X(Discord_Client_SetStatusChangedCallback) \
    X(Discord_Client_GetCurrentUser) \
    X(Discord_UserHandle_Id) \
    X(Discord_UserHandle_Status) \
    X(Discord_UserHandle_Drop) \
    X(Discord_ClientResult_Successful) \
    X(Discord_ClientResult_Type) \
    X(Discord_ClientResult_Status) \
    X(Discord_ClientResult_Retryable) \
    X(Discord_ClientResult_RetryAfter) \
    X(Discord_ClientResult_Drop) \
    X(Discord_Client_SetOnlineStatus)

#define MEMBER(fn) __typeof__(&fn) fn;
static struct { SDK_CALLS(MEMBER) } sdk;
#undef MEMBER

#define ENUM(fn) sym_##fn,
enum { SDK_CALLS(ENUM) sym_count };
#undef ENUM
#define STR(fn) #fn,
static const char *names[] = { SDK_CALLS(STR) };
#undef STR

enum { INITIAL, AUTH, EXCHANGE, AUTHENTICATED, CONNECTING, READY, FAILED, CLOSED, REFRESHING, AUTH_CANCELLED };
/* Public values in Discord's Client::Status, StatusType, AuthorizationTokenType.
 * No undocumented commands are called. */
enum { DISCONNECTED = Discord_Client_Status_Disconnected, SOCKET_READY = Discord_Client_Status_Ready,
    ONLINE = Discord_StatusType_Online, IDLE = Discord_StatusType_Idle, DND = Discord_StatusType_Dnd, INVISIBLE = Discord_StatusType_Invisible,
    BEARER = Discord_AuthorizationTokenType_Bearer };
enum { WRITE_NONE, WRITE_PENDING, WRITE_OK, WRITE_FAILED };

static int phase, active, failed_at, last_write, bound[sym_count], verifier_ready;
static uint64_t client_id, expected_user;
static Discord_Client client;
/* An SDK queue can contain disconnect+ready in a single RunCallbacks. The
 * worker must still discard the old connection's lease in that case. */
static uint32_t connection_epoch;
static void on_connection(Discord_Client_Status status, Discord_Client_Error error,
    int32_t detail, void *unused) {
    (void)error; (void)detail; (void)unused;
    if (active && status != Discord_Client_Status_Ready) ++connection_epoch;
}
uint32_t ma_connection_epoch(void) { return connection_epoch; }
static Discord_AuthorizationCodeVerifier verifier;

/* Optional long-running mode. Enable only for the verified, authorized runtime. */
enum { PROVIDER_DATA_MAX=4096, DPAPI_CIPHER_MAX=65536, DPAPI_UI_FORBIDDEN=1 };
typedef struct { uint32_t size; uint8_t *ptr; } DataBlob;
typedef char BlobLayout[(sizeof(DataBlob)==16) ? 1 : -1];
typedef int (*ProtectFn)(DataBlob*,const uint16_t*,DataBlob*,void*,void*,uint32_t,DataBlob*);
typedef int (*UnprotectFn)(DataBlob*,uint16_t**,DataBlob*,void*,void*,uint32_t,DataBlob*);
typedef void *(*FreeWinFn)(void*);
/* Closed, non-sensitive failure vocabulary shared with the Rust worker. */
enum { RESULT_OTHER, RESULT_TRANSIENT, RESULT_REJECTED, RESULT_ABORTED, RESULT_RATE_LIMITED };
static int failure_kind, retry_after_ms, rotated;
static __typeof__(&Discord_Client_RefreshToken) refreshFn;
static ProtectFn protectFn;
static UnprotectFn unprotectFn;
static FreeWinFn freeWinFn;
static uint8_t refresh_memory[PROVIDER_DATA_MAX];
static uint32_t refresh_length;
static int32_t access_expires;
static int revision;
static const uint64_t dpapi_magic = 0x4d79416374507232ULL;

static void wipe(void *data, size_t size) {
    volatile uint8_t *p = data;
    for (size_t i=0; i<size; ++i) p[i] = 0;
}
static void copy_bytes(uint8_t *dst, const uint8_t *src, size_t size) {
    for (size_t i=0; i<size; ++i) dst[i] = src[i];
}
static void accept_refresh(Discord_String refresh, int32_t expires) {
    if (!refreshFn) return;
    if (refresh.ptr && refresh.size && refresh.size <= PROVIDER_DATA_MAX) {
        wipe(refresh_memory, refresh_length);
        copy_bytes(refresh_memory, refresh.ptr, refresh.size);
        refresh_length = (uint32_t)refresh.size;
        ++revision;
    }
    access_expires = expires;
}


int ma_count(void) { return sym_count; }
const char *ma_name(int i) { return (i >= 0 && i < sym_count) ? names[i] : NULL; }
int ma_bind(int i, void *target) {
    if (!target || phase != INITIAL || i < 0 || i >= sym_count) return 0;
    switch (i) {
#define BIND(fn) case sym_##fn: sdk.fn = (__typeof__(&fn))target; break;
        SDK_CALLS(BIND)
#undef BIND
        default: return 0;
    }
    bound[i] = 1;
    return 1;
}

static int ready_to_bind(void) {
    for (int i = 0; i < sym_count; ++i) if (!bound[i]) return 0;
    return 1;
}

static void release_string(Discord_String s, int wipe) {
    if (!s.ptr) return;
    if (wipe && s.size <= 65 * 1024) {
        volatile uint8_t *p = s.ptr;
        for (size_t i = 0; i < s.size; ++i) p[i] = 0;
    }
    sdk.Discord_Free(s.ptr);
}

/* The supplied result owns its payload. The C++ wrapper also copies the
 * C handle and destroys its owned contents after calling the user's callback. */
static int finish(Discord_ClientResult *result, int *kind) {
    if (kind) { *kind = RESULT_OTHER; retry_after_ms = 0; }
    if (!result) return 0;
    Discord_ClientResult copy = *result;
    int ok = (int)sdk.Discord_ClientResult_Successful(&copy);
    if (!ok && kind) {
        /* Do not inspect strings or OAuth response bodies. Honor the SDK's
         * safe-to-retry verdict; a refresh request may already have rotated. */
        int type = (int)sdk.Discord_ClientResult_Type(&copy);
        int status = (int)sdk.Discord_ClientResult_Status(&copy);
        if (type == Discord_ErrorType_Aborted) *kind = RESULT_ABORTED;
        else if (status == 429) {
            *kind = RESULT_RATE_LIMITED;
            float seconds = sdk.Discord_ClientResult_RetryAfter(&copy);
            retry_after_ms = !(seconds > 0) ? 5000
                : seconds > 60 ? 60001 : (int)(seconds * 1000.0f) + 1;
        } else if (type == Discord_ErrorType_AuthorizationFailed
                || status == 400 || status == 401 || status == 403)
            *kind = RESULT_REJECTED;
        else if (sdk.Discord_ClientResult_Retryable(&copy)) *kind = RESULT_TRANSIENT;
    }
    sdk.Discord_ClientResult_Drop(&copy);
    return ok;
}

static void handshake_failed(int cancelled) {
    failed_at = cancelled ? AUTH_CANCELLED : phase;
    phase = FAILED;
}

static void on_applied(Discord_ClientResult *result, void *user_data) {
    (void)user_data;
    int ok = finish(result, NULL);
    if (active && last_write == WRITE_PENDING) last_write = ok ? WRITE_OK : WRITE_FAILED;
}

static void on_updated(Discord_ClientResult *result, void *user_data) {
    (void)user_data;
    int kind;
    int ok = finish(result, &kind);
    if (!active || phase != AUTHENTICATED) return;
    if (!ok) { failure_kind = kind; handshake_failed(0); return; }
    phase = CONNECTING;
    if ((int)sdk.Discord_Client_GetStatus(&client)==DISCONNECTED) sdk.Discord_Client_Connect(&client);
}

static void on_token(Discord_ClientResult *result, Discord_String access,
    Discord_String refresh, Discord_AuthorizationTokenType kind, int32_t expires,
    Discord_String scopes, void *user_data) {
    (void)user_data;
    int why;
    int ok = finish(result, &why);
    if (active && (phase == EXCHANGE || phase == REFRESHING)) {
        int renewed = phase == REFRESHING;
        int valid_refresh = refresh.ptr && refresh.size && refresh.size <= PROVIDER_DATA_MAX;
        /* A successful response rotates a previously verified grant even if
         * updating/connecting the SDK afterwards fails. Preserve it separately. */
        if (ok && valid_refresh) {
            accept_refresh(refresh, expires);
            rotated = renewed;
        }
        if (ok && (!renewed || valid_refresh) && (int)kind == BEARER && access.ptr && access.size) {
            access_expires = expires;
            phase = AUTHENTICATED;
            sdk.Discord_Client_UpdateToken(&client, kind, access,
                on_updated, NULL, NULL);
        } else {
            failure_kind = why;
            handshake_failed(0);
        }
    }
    /* Raw OAuth strings stay in native memory; release callback-owned buffers. */
    release_string(scopes, 0);
    release_string(refresh, 1);
    release_string(access, 1);
}

static void on_auth(Discord_ClientResult *result, Discord_String code,
    Discord_String uri, void *user_data) {
    (void)user_data;
    int why;
    int ok = finish(result, &why);
    if (active && phase == AUTH) {
        if (ok && code.ptr && code.size && uri.ptr && uri.size) {
            Discord_String secret = {0};
            sdk.Discord_AuthorizationCodeVerifier_Verifier(&verifier, &secret);
            if (secret.ptr && secret.size) {
                phase = EXCHANGE;
                sdk.Discord_Client_GetToken(&client, client_id, code, secret, uri,
                    on_token, NULL, NULL);
            } else handshake_failed(0);
            release_string(secret, 1);
        } else handshake_failed(why == RESULT_ABORTED);
    }
    if (verifier_ready) {
        sdk.Discord_AuthorizationCodeVerifier_Drop(&verifier);
        verifier_ready = 0;
    }
    release_string(uri, 0);
    release_string(code, 1);
}

int ma_start(uint64_t app, uint64_t user) {
    if (phase != INITIAL || !app || !ready_to_bind()) return 0;
    client_id = app; expected_user = user;
    sdk.Discord_Client_Init(&client);
    active = 1;
    sdk.Discord_Client_SetStatusChangedCallback(&client,on_connection,NULL,NULL);
    sdk.Discord_Client_SetApplicationId(&client, client_id);
    sdk.Discord_Client_CreateAuthorizationCodeVerifier(&client, &verifier);
    verifier_ready = 1;
    Discord_AuthorizationCodeChallenge challenge = {0};
    Discord_AuthorizationArgs args = {0};
    sdk.Discord_AuthorizationCodeVerifier_Challenge(&verifier, &challenge);
    sdk.Discord_AuthorizationArgs_Init(&args);
    sdk.Discord_AuthorizationArgs_SetClientId(&args, client_id);
    sdk.Discord_AuthorizationArgs_SetCodeChallenge(&args, &challenge);
    uint8_t scope_text[] = "openid sdk.social_layer_presence";
    Discord_String scope = {scope_text, sizeof scope_text - 1};
    sdk.Discord_AuthorizationArgs_SetScopes(&args, scope);
    phase = AUTH;
    sdk.Discord_Client_Authorize(&client, &args,
        on_auth, NULL, NULL);
    sdk.Discord_AuthorizationArgs_Drop(&args);
    sdk.Discord_AuthorizationCodeChallenge_Drop(&challenge);
    return 1;
}

int ma_poll(void) {
    if (!active) return phase;
    sdk.Discord_RunCallbacks();
    if (phase == CONNECTING && (int)sdk.Discord_Client_GetStatus(&client) == SOCKET_READY) phase = READY;
    return phase;
}

uint64_t ma_user_id(void) {
    if (!active || phase != READY || (int)sdk.Discord_Client_GetStatus(&client) != SOCKET_READY) return 0;
    Discord_UserHandle user = {0};
    sdk.Discord_Client_GetCurrentUser(&client, &user);
    if (!user.opaque) return 0;
    uint64_t id = sdk.Discord_UserHandle_Id(&user);
    sdk.Discord_UserHandle_Drop(&user);
    return id;
}

int ma_bind_user(uint64_t id) {
    if (!id || (expected_user && id != expected_user) || ma_user_id() != id) return 0;
    expected_user = id;
    return 1;
}

/* Read-only continuity observation during refresh; never authorizes a write. */
int ma_observed(void) {
    if (!active || !expected_user || (int)sdk.Discord_Client_GetStatus(&client) != SOCKET_READY) return -1;
    Discord_UserHandle user = {0};
    sdk.Discord_Client_GetCurrentUser(&client, &user);
    if (!user.opaque) return -1;
    uint64_t id = sdk.Discord_UserHandle_Id(&user);
    int status = !id ? -1 : (expected_user && id == expected_user
        ? (int)sdk.Discord_UserHandle_Status(&user) : -2);
    sdk.Discord_UserHandle_Drop(&user);
    return status;
}

int ma_current(void) { return phase == READY ? ma_observed() : -1; }

int ma_apply(int requested, int from) {
    if (phase != READY || last_write == WRITE_PENDING || requested == from) return 0;
    if (requested != ONLINE && requested != IDLE && requested != DND && requested != INVISIBLE) return 0;
    if (from != ONLINE && from != IDLE && from != DND && from != INVISIBLE) return 0;
    if (ma_current() != from) return 0;
    last_write = WRITE_PENDING;
    sdk.Discord_Client_SetOnlineStatus(&client, (Discord_StatusType)requested,
        on_applied, NULL, NULL);
    return 1;
}

int ma_write_state(void) { return last_write; }
int ma_handshake_stage(void) { return phase==FAILED ? failed_at : phase; }
int ma_failure_kind(void) { return failure_kind; }
int ma_retry_after_ms(void) { return retry_after_ms; }
int ma_rotated(void) { return rotated; }
void ma_stop(void) {
    if (!active) return;
    active = 0; phase = CLOSED;
    wipe(refresh_memory, refresh_length); refresh_length=0; access_expires=0;
    if (verifier_ready) {
        sdk.Discord_AuthorizationCodeVerifier_Drop(&verifier);
        verifier_ready = 0;
    }
    if ((int)sdk.Discord_Client_GetStatus(&client) != DISCONNECTED) sdk.Discord_Client_Disconnect(&client);
    sdk.Discord_Client_Drop(&client);
}

/* Harmless ABI smoke: return and release an SDK-owned public string, with no Client. */
int ma_check_scopes(void) {
    if (!ready_to_bind() || phase != INITIAL) return 0;
    Discord_String s = {0};
    static const char want[] = "openid sdk.social_layer_presence";
    sdk.Discord_Client_GetDefaultPresenceScopes(&s);
    int ok=s.ptr && s.size==sizeof want-1;
    if (ok) for (size_t i=0; i<s.size; ++i) if (s.ptr[i]!=(uint8_t)want[i]) { ok=0; break; }
    sdk.Discord_Free(s.ptr);
    return ok;
}

/* Set function pointers only from Microsoft system DLLs and the signed SDK. */
int ma_configure_runtime(void *renew, void *encrypt, void *decrypt, void *deallocate) {
    if (phase != INITIAL || active || !renew) return 0;
    refreshFn = (__typeof__(&Discord_Client_RefreshToken))renew;
    protectFn = (ProtectFn)encrypt; unprotectFn = (UnprotectFn)decrypt; freeWinFn = (FreeWinFn)deallocate;
    return 1;
}
int ma_revision(void) { return revision; }
int ma_expiry(void) { return (int)access_expires; }

static void request_refresh(void) {
    rotated = 0; failure_kind = RESULT_OTHER; retry_after_ms = 0;
    Discord_String input = {refresh_memory, refresh_length};
    phase = REFRESHING;
    refreshFn(&client,client_id,input,on_token,NULL,NULL);
}
int ma_refresh(void) {
    if (!refreshFn || !refresh_length || !active || phase!=READY || last_write==WRITE_PENDING) return 0;
    if (ma_current() < 0) return 0;
    request_refresh();
    return 1;
}

int ma_save_blob(uint8_t *encrypted, uint32_t capacity) {
    if (!protectFn || !freeWinFn || !encrypted || capacity > DPAPI_CIPHER_MAX
            || !refresh_length || !expected_user || (!rotated && ma_current() < 0)) return 0;
    uint64_t scope[3] = {dpapi_magic,client_id,expected_user};
    DataBlob entropy = {sizeof scope,(uint8_t*)scope};
    DataBlob src = {refresh_length,refresh_memory}, dest = {0};
    int ok = protectFn(&src,NULL,&entropy,NULL,NULL,DPAPI_UI_FORBIDDEN,&dest);
    int size = 0;
    if (ok && dest.ptr && dest.size && dest.size<=capacity) {
        copy_bytes(encrypted,dest.ptr,dest.size);
        size=(int)dest.size;
    }
    if (dest.ptr) freeWinFn(dest.ptr);
    return size;
}

int ma_resume(uint64_t app, uint64_t user, uint8_t *encrypted, uint32_t size) {
    if (phase!=INITIAL || !refreshFn || !unprotectFn || !freeWinFn || !app || !user ||
        !encrypted || !size || size>DPAPI_CIPHER_MAX || !ready_to_bind()) return 0;
    uint64_t scope[3] = {dpapi_magic,app,user};
    DataBlob entropy = {sizeof scope,(uint8_t*)scope};
    DataBlob src = {size,encrypted}, dest = {0};
    int ok = unprotectFn(&src,NULL,&entropy,NULL,NULL,DPAPI_UI_FORBIDDEN,&dest);
    if (ok && dest.ptr && dest.size && dest.size <= PROVIDER_DATA_MAX) {
        copy_bytes(refresh_memory,dest.ptr,dest.size);
        refresh_length=dest.size;
    }
    if (dest.ptr) {
        if (dest.size <= DPAPI_CIPHER_MAX) wipe(dest.ptr,dest.size);
        freeWinFn(dest.ptr);
    }
    if (!refresh_length) return 0;
    client_id=app; expected_user=user;
    sdk.Discord_Client_Init(&client);
    active=1;
    sdk.Discord_Client_SetStatusChangedCallback(&client,on_connection,NULL,NULL);
    sdk.Discord_Client_SetApplicationId(&client,client_id);
    request_refresh();
    return 1;
}

int ma_reset(void) {
    if (active || phase!=CLOSED) return 0;
    sdk.Discord_ResetCallbacks();
    phase=INITIAL; failed_at=INITIAL; last_write=WRITE_NONE;
    revision=0; client_id=0; expected_user=0;
    failure_kind=RESULT_OTHER; retry_after_ms=0; rotated=0;
    return 1;
}
