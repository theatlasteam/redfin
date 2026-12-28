// WPE's wl_egl_window v3 -> KGSL pbuffer -> wl_shm ARGB8888.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <string.h>
#include <stdlib.h>
#include <stdio.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include <GLES2/gl2.h>
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <pthread.h>

struct window {
    intptr_t version;
    int width, height, dx, dy, attached_width, attached_height;
    void *priv;
    void (*resize)(void *, void *);
    void (*destroy)(void *);
    struct wl_surface *surface;
};
struct frame {
    EGLSurface egl;
    struct wl_surface *surface;
    struct wl_shm *shm;
    struct wl_event_queue *queue;
    int width, height;
    struct frame *next;
};
static struct frame *frames;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;

EGLDisplay eglGetDisplay(EGLNativeDisplayType native) {
    return eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, NULL, NULL);
}
EGLBoolean eglChooseConfig(EGLDisplay d, const EGLint *a, EGLConfig *c, EGLint n, EGLint *r) {
    typeof(&eglChooseConfig) real = dlsym(RTLD_NEXT, "eglChooseConfig");
    EGLint b[129];
    if (!a) return real(d,a,c,n,r);
    int i=0;
    for (; a[i]!=EGL_NONE; i+=2) {
        if(i>=128) return EGL_FALSE;
        b[i]=a[i]; b[i+1]=a[i]==EGL_SURFACE_TYPE ? EGL_PBUFFER_BIT : a[i+1];
    }
    b[i]=EGL_NONE;
    return real(d,b,c,n,r);
}
static void global(void *data,struct wl_registry *reg,uint32_t id,const char *name,uint32_t version) {
    struct frame *f=data;
    if(!strcmp(name,"wl_shm") && !f->shm) f->shm=wl_registry_bind(reg,id,&wl_shm_interface,1);
}
static void removed(void *data,struct wl_registry *reg,uint32_t id) {}
static const struct wl_registry_listener listener={global,removed};
static void release_frame(struct frame *f) {
    if(f->shm) wl_shm_destroy(f->shm);
    if(f->queue) wl_event_queue_destroy(f->queue);
    free(f);
}
EGLSurface eglCreateWindowSurface(EGLDisplay d,EGLConfig c,EGLNativeWindowType native,const EGLint *a) {
    struct window *w=(void*)native;
    if(!w || w->version!=3 || !w->surface || w->width<=0 || w->height<=0 || w->width>4096 || w->height>4096) return EGL_NO_SURFACE;
    struct frame *f=calloc(1,sizeof(*f));
    if(!f) return EGL_NO_SURFACE;
    f->surface=w->surface; f->width=w->width; f->height=w->height;
    struct wl_display *display=wl_proxy_get_display((void*)w->surface);
    f->queue=wl_display_create_queue(display);
    struct wl_registry *reg=wl_display_get_registry(display);
    if(reg && f->queue) {
        wl_proxy_set_queue((void*)reg,f->queue);
        wl_registry_add_listener(reg,&listener,f);
        wl_display_roundtrip_queue(display,f->queue);
    }
    if(reg) wl_registry_destroy(reg);
    if(!f->shm) goto fail;
    EGLint attrs[]={EGL_WIDTH,f->width,EGL_HEIGHT,f->height,EGL_NONE};
    f->egl=eglCreatePbufferSurface(d,c,attrs);
    if(!f->egl) goto fail;
    pthread_mutex_lock(&lock);
    f->next=frames; frames=f;
    pthread_mutex_unlock(&lock);
    return f->egl;
fail:
    release_frame(f); return EGL_NO_SURFACE;
}
EGLBoolean eglDestroySurface(EGLDisplay d,EGLSurface s) {
    typeof(&eglDestroySurface) real=dlsym(RTLD_NEXT,"eglDestroySurface");
    pthread_mutex_lock(&lock);
    for(struct frame **p=&frames;*p;p=&(*p)->next) if((*p)->egl==s) {
        struct frame *f=*p; *p=f->next; release_frame(f); break;
    }
    pthread_mutex_unlock(&lock);
    return real(d,s);
}
static int present(struct frame *f) {
    int w=f->width,h=f->height,len=w*h*4;
    int fd=memfd_create("lavender",MFD_CLOEXEC);
    if(fd<0) return 0;
    int ok=0;
    if(ftruncate(fd,len)) goto done;
    uint32_t *pixels=mmap(NULL,len,PROT_READ|PROT_WRITE,MAP_SHARED,fd,0);
    if(pixels==MAP_FAILED) goto done;
    GLint align;
    glGetIntegerv(GL_PACK_ALIGNMENT,&align); glPixelStorei(GL_PACK_ALIGNMENT,4);
    glReadPixels(0,0,w,h,GL_RGBA,GL_UNSIGNED_BYTE,pixels);
    glPixelStorei(GL_PACK_ALIGNMENT,align);
    // Reverse rows and swap red/blue in a single pass.
    for(int y=0;y<(h+1)/2;y++) for(int x=0;x<w;x++) {
        int i=y*w+x,j=(h-y-1)*w+x;
        uint32_t a=pixels[i],b=pixels[j];
        pixels[j]=(a&0xff00ff00)|((a&255)<<16)|((a>>16)&255);
        pixels[i]=(b&0xff00ff00)|((b&255)<<16)|((b>>16)&255);
    }
    munmap(pixels,len);
    struct wl_shm_pool *pool=wl_shm_create_pool(f->shm,fd,len);
    if(!pool) goto done;
    struct wl_buffer *buffer=wl_shm_pool_create_buffer(pool,0,w,h,w*4,WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool);
    if(!buffer) goto done;
    wl_surface_attach(f->surface,buffer,0,0);
    wl_surface_damage(f->surface,0,0,w,h);
    wl_surface_commit(f->surface);
    wl_buffer_destroy(buffer);
    wl_display_flush(wl_proxy_get_display((void*)f->surface));
    ok=1;
done:
    close(fd); return ok;
}
EGLBoolean eglSwapBuffers(EGLDisplay d,EGLSurface s) {
    typeof(&eglSwapBuffers) real=dlsym(RTLD_NEXT,"eglSwapBuffers");
    pthread_mutex_lock(&lock);
    int ok=1;
    for(struct frame *f=frames;f;f=f->next) if(f->egl==s){ok=present(f);break;}
    pthread_mutex_unlock(&lock);
    return ok && real(d,s);
}
