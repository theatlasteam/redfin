#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
extern void *android_dlopen(const char*,int),*android_dlsym(void*,const char*);
extern char *android_dlerror(void);
static void *egl,*gles;
static void *(*vendor_proc)(const char*);
static void *open_vendor_lib(const char *leaf){
 const char *env=getenv("REDFIN_ANDROID_VENDOR_LIB");
 char path[512];
 if(env&&*env){
  snprintf(path,sizeof(path),"%s/egl/%s",env,leaf);
  void *h=android_dlopen(path,2); if(h)return h;
  snprintf(path,sizeof(path),"%s/%s",env,leaf);
  h=android_dlopen(path,2); if(h)return h;
 }
 const char *dirs[]={"/vendor_fw/lib64","/vendor/lib64"};
 for(unsigned i=0;i<sizeof(dirs)/sizeof(dirs[0]);i++){
  snprintf(path,sizeof(path),"%s/egl/%s",dirs[i],leaf);
  void *h=android_dlopen(path,2); if(h)return h;
 }
 return NULL;
}
static void *resolve(const char *name){
 if(!egl){
  egl=open_vendor_lib("libEGL_mtk.so");
  if(!egl){fprintf(stderr,"EGL: %s\n",android_dlerror());_exit(50);}
  vendor_proc=android_dlsym(egl,"eglGetProcAddress");
  gles=open_vendor_lib("libGLESv2_mtk.so");
  if(!gles)_exit(51);
 }
 void *p=android_dlsym(name[0]=='e'?egl:gles,name);
 return p?p:vendor_proc(name);
}
int eglSwapBuffers(void*,void*);
int eglSwapBuffersWithDamageKHR(void*,void*,int*,int);
void glFlush(void);
void *eglGetDisplay(void *display){fprintf(stderr,"%d eglGetDisplay\n",getpid());return ((void*(*)(void*))resolve("eglGetDisplay"))(0);}
void *eglGetPlatformDisplay(unsigned type,void *d,void *attr){return eglGetDisplay(NULL);}
static const unsigned char *renderer(unsigned key){
 const unsigned char *(*get)(unsigned)=resolve("glGetString");
 const unsigned char *s=get(key);
 static int logged;
 if(!logged && s){logged=1;fprintf(stderr,"WebKit GLES pid=%d renderer=%s\n",getpid(),get(0x1f01));}
 return s;
}
const char *eglQueryString(void *dpy,int name);
void *eglGetProcAddress(const char *name){
 if(!strcmp(name,"eglGetDisplay"))return eglGetDisplay;
 if(!strcmp(name,"glGetString"))return renderer;
 if(!strcmp(name,"eglQueryString"))return eglQueryString;
 if(!strcmp(name,"eglSwapBuffers"))return eglSwapBuffers;
 if(!strcmp(name,"eglSwapBuffersWithDamageKHR")||!strcmp(name,"eglSwapBuffersWithDamageEXT"))return eglSwapBuffersWithDamageKHR;
 if(!strcmp(name,"glFlush"))return glFlush;
 if(!strncmp(name,"eglGetPlatformDisplay",21))return eglGetPlatformDisplay;
 return resolve(name);
}
// Tail-call with the original integer and floating point argument registers.
__attribute__((used)) static void *lookup(const char *name){
 if(!strcmp(name,"glGetString"))return renderer;
 void *p=resolve(name); if(!p){fprintf(stderr,"missing %s\n",name);_exit(55);}return p;
}

// Hide partial-update extensions: the dmabuf pool hands WebKit buffers without
// stable age, so damage-only repaints leave stale/blank regions on screen.
static int is_ext(const char *p, size_t n, const char *ext){
 size_t len=strlen(ext);
 return n==len&&memcmp(p,ext,n)==0;
}
static const char *filter_exts(const char *in){
 static __thread char out[8192]; char *w=out; if(!in)return in;
 const char *p=in;
 while(*p){
  const char *e=p; while(*e&&*e!=' ')e++;
  size_t n=(size_t)(e-p);
  int drop=is_ext(p,n,"EGL_EXT_buffer_age")
   ||is_ext(p,n,"EGL_KHR_partial_update")
   ||is_ext(p,n,"EGL_KHR_swap_buffers_with_damage")
   ||is_ext(p,n,"EGL_EXT_swap_buffers_with_damage");
  if(!drop&&n&&(size_t)(w-out)+n+2<sizeof(out)){memcpy(w,p,n);w+=n;*w++=' ';}
  p=e; while(*p==' ')p++;
 }
 *w=0; return out;
}
const char *eglQueryString(void *dpy,int name){
 const char *(*q)(void*,int)=resolve("eglQueryString");
 const char *r=q(dpy,name);
 return name==0x3055?filter_exts(r):r;
}

/* The dmabuf pool gives WebKit an imported ION buffer and reads it from the
   UI process as soon as Wayland commit fires. Without a client-side GPU
   completion point those CPU reads race queued GLES work and capture partial
   frames (missing app bars, torn regions). Finish once per swap/flush. */
static void finish_gpu(void){
 static void (*finish)(void);
 if(!finish) finish=(void(*)(void))resolve("glFinish");
 if(finish) finish();
}

/* WebKit renders into the shared dmabuf offscreen and calls glFlush at the
   end of each frame. Finish the GPU work there before the UI process reads
   the buffer, otherwise cached reads capture half-drawn frames. Set
   REDFIN_EGL_NO_FINISH=1 only for driver debugging. */
static int keep_running(void){
 static int skip=-1;
 if(skip<0) skip=getenv("REDFIN_EGL_NO_FINISH")!=NULL;
 return !skip;
}
int eglSwapBuffers(void *dpy,void *surface){
 static int (*swap)(void*,void*);
 if(!swap) swap=(int(*)(void*,void*))resolve("eglSwapBuffers");
 int r=swap(dpy,surface);
 // Complete GPU work before the dmabuf is committed to the UI process and
 // read by the CPU. Only finish at frame boundaries, never on every gl call.
 if(keep_running()) finish_gpu();
 return r;
}
int eglSwapBuffersWithDamageKHR(void *dpy,void *surface,int *rects,int n_rects){
 (void)rects;(void)n_rects;
 return eglSwapBuffers(dpy,surface);
}
int eglSwapBuffersWithDamageEXT(void *dpy,void *surface,int *rects,int n_rects){
 return eglSwapBuffersWithDamageKHR(dpy,surface,rects,n_rects);
}
void glFlush(void){
 static void (*flush)(void);
 if(!flush) flush=(void(*)(void))resolve("glFlush");
 flush();if(keep_running())finish_gpu();
}
#define EXPORT(name) __asm__(".text\n.align 2\n.global " #name "\n.type " #name ",%function\n" #name ":\n" \
"adrp x16, addr_" #name "\nldr x16,[x16,:lo12:addr_" #name "]\ncbnz x16,1f\n" \
"stp x29,x30,[sp,#-208]!\nstp x0,x1,[sp,16]\nstp x2,x3,[sp,32]\nstp x4,x5,[sp,48]\nstp x6,x7,[sp,64]\n" \
"stp q0,q1,[sp,80]\nstp q2,q3,[sp,112]\nstp q4,q5,[sp,144]\nstp q6,q7,[sp,176]\n" \
"adr x0,str_" #name "\nbl lookup\nmov x16,x0\nadrp x17,addr_" #name "\nstr x16,[x17,:lo12:addr_" #name "]\n" \
"ldp q0,q1,[sp,80]\nldp q2,q3,[sp,112]\nldp q4,q5,[sp,144]\nldp q6,q7,[sp,176]\n" \
"ldp x0,x1,[sp,16]\nldp x2,x3,[sp,32]\nldp x4,x5,[sp,48]\nldp x6,x7,[sp,64]\nldp x29,x30,[sp],#208\n" \
"1: br x16\nstr_" #name ": .asciz \"" #name "\"\n.bss\n.align 3\naddr_" #name ": .zero 8\n.text\n");
#include "symbols.inc"
