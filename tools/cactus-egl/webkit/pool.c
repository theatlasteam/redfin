// Private dmabuf pool adapter for the two fixed-size Redfin WPE views on Cactus.
// Cached ION buffers keep CPU readback fast (~3 ms/frame); bridge.c finishes
// GPU work before each dmabuf commit so cached reads never see partial frames.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdint.h>
#include <wpe/unstable/fdo-dmabuf.h>
typedef struct wpe_dmabuf_pool_entry Entry;
typedef void (*Frame)(void*,const unsigned char*,unsigned,unsigned,unsigned);
typedef struct {
 struct wpe_view_backend_dmabuf_pool_fdo *pool;
 void *data;
 Frame frame;
 unsigned width,height,pitch;
} View;
typedef struct { int fd; void *map; size_t len; } Buffer;
#define DRM_FORMAT_ABGR8888 0x34324241u
#define ION_FLAG 1
static Buffer *make_buffer(View *v){
 struct allocation { unsigned long len,alignment; unsigned mask,flags; int handle; } alloc={v->pitch*v->height,4096,1<<10,ION_FLAG,0};
 struct share { int handle,fd; } shared;
 int ion=open("/dev/ion",O_RDWR|O_CLOEXEC);
 if(ion<0)return NULL;
 if(ioctl(ion,_IOWR('I',0,struct allocation),&alloc)<0){close(ion);return NULL;}
 shared.handle=alloc.handle;
 int rc=ioctl(ion,_IOWR('I',4,struct share),&shared);
 ioctl(ion,_IOWR('I',1,int),&alloc.handle);close(ion);
 if(rc<0)return NULL;
 Buffer *b=calloc(1,sizeof(*b));
 if(!b){close(shared.fd);return NULL;}
 b->fd=shared.fd;b->len=alloc.len;
 b->map=mmap(NULL,b->len,PROT_READ|PROT_WRITE,MAP_SHARED,b->fd,0);
 if(b->map==MAP_FAILED){close(b->fd);free(b);return NULL;}
 return b;
}
static Entry *create(void *data){
 View *v=data;
 Buffer *b=make_buffer(v);
 if(!b)return NULL;
 struct wpe_dmabuf_pool_entry_init info={.width=v->width,.height=v->height,.format=DRM_FORMAT_ABGR8888,.num_planes=1,.fds={b->fd,-1,-1,-1},.strides={v->pitch}};
 Entry *e=wpe_dmabuf_pool_entry_create(&info);
 if(!e){munmap(b->map,b->len);close(b->fd);free(b);return NULL;}
 wpe_dmabuf_pool_entry_set_user_data(e,b);
 return e;
}
static void destroy(void *data,Entry *e){
 (void)data;
 Buffer *b=wpe_dmabuf_pool_entry_get_user_data(e);
 if(b){munmap(b->map,b->len);close(b->fd);free(b);}
 wpe_dmabuf_pool_entry_destroy(e);
}
static void commit(void *data,Entry *e){
 View *v=data;
 Buffer *b=wpe_dmabuf_pool_entry_get_user_data(e);
 v->frame(v->data,b->map,v->width,v->height,v->pitch);
 wpe_view_backend_dmabuf_pool_fdo_dispatch_frame_complete(v->pool);
 wpe_view_backend_dmabuf_pool_fdo_dispatch_release_entry(v->pool,e);
}
View *redfin_create(void *data,unsigned w,unsigned h,unsigned scale,Frame cb){
 static const struct wpe_view_backend_dmabuf_pool_fdo_client client={create,destroy,commit};
 View *v=calloc(1,sizeof(*v));if(!v)return NULL;
 v->width=w*scale;v->height=h*scale;v->pitch=((v->width+31)&~31)*4;v->frame=cb;v->data=data;
 v->pool=wpe_view_backend_dmabuf_pool_fdo_create(&client,v,w,h);
 if(!v->pool){free(v);return NULL;}return v;
}
struct wpe_view_backend *redfin_backend(View *v){return wpe_view_backend_dmabuf_pool_fdo_get_view_backend(v->pool);}
void redfin_destroy(View *v){wpe_view_backend_dmabuf_pool_fdo_destroy(v->pool);free(v);}
