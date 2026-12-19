/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
#if defined(_MSC_VER) && !defined(__clang__)
#include <intrin.h>
#endif
typedef unsigned int U32;
typedef struct { U32 a; unsigned short b,c; unsigned char d[8]; } Guid;
typedef struct { Guid guid; U32 length; unsigned char data[1]; } Setting;
typedef struct { U32 size, tick; } Input;
typedef U32 (*Callback)(void*,U32,void*);
typedef struct { Callback callback; void *context; } Subscription;
typedef U32 (*Register)(const Guid*,U32,void*,void**);
typedef U32 (*Unregister)(void*);

typedef int (*ReadInput)(Input*);
typedef U32 (*ReadTick)(void);
static const Guid display = {0x2b84c20e,0xad23,0x4ddf,{0x93,0xdb,0x05,0xff,0xbd,0x7e,0xfc,0xa5}};
static void *handle;
static volatile long state = -1;

static Unregister unregister;
static ReadInput input;
static ReadTick tick;
static U32 receive(void *context,U32 type,void *raw) {
  (void)context;
  if(type!=0x8013 || !raw) return 0;
  Setting *setting=raw;
  const unsigned char *a=(const unsigned char*)&setting->guid, *b=(const unsigned char*)&display;
  for(int i=0;i<16;++i) if(a[i]!=b[i]) return 0;
  if(setting->length!=4) return 0;
  unsigned char *d=setting->data;
  if(!d[1]&&!d[2]&&!d[3]&&d[0]<=2) {
#if defined(_MSC_VER) && !defined(__clang__)
    _InterlockedExchange(&state, (long)d[0]);
#else
    __atomic_store_n(&state, (long)d[0], __ATOMIC_SEQ_CST);
#endif
  }
  return 0;
}
static Subscription subscription={receive,0};
U32 power_start(Register reg, Unregister unreg, ReadInput ri, ReadTick rt) {
  if(handle || !reg || !unreg || !ri || !rt) return 87;
  unregister=unreg; input=ri; tick=rt;
  return reg(&display,2,&subscription,&handle);
}
int power_display(void) {
  /* Aligned 32-bit volatile loads are atomic on x64. */
  return state;
}
int power_idle(void) {
  Input v={8,0};
  if(!input || !input(&v)) return -1;
  U32 age=tick()-v.tick;
  return age<=0x7fffffffu?(int)age:-1;
}
U32 power_stop(void) {
  if(!handle) return 0;
  U32 error=unregister(handle);
  if(!error) handle=0;
  return error;
}
