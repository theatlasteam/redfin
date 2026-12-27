// Private adapter for the two fixed-size Redfin WPE views on Cactus.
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
typedef struct { int fd; void *map; size_t len; } Buffer;
typedef struct {
 struct wpe_view_backend_dmabuf_pool_fdo *pool;
 void *data;
 Frame frame;
 unsigned width,height,pitch;
 unsigned char *last;
 size_t last_len;
 Buffer **bufs;
 size_t nbuf, cap;
} View;
#define DRM_FORMAT_ABGR8888 0x34324241u
#define DMA_BUF_SYNC_READ 1u
#define DMA_BUF_SYNC_READ_END (DMA_BUF_SYNC_READ|4u)
#define DMA_BUF_SYNC_WRITE 2u
#define DMA_BUF_SYNC_WRITE_END (DMA_BUF_SYNC_WRITE|4u)

static void seed_buffer(View *v, Buffer *b){
 if(!v->last||!v->last_len||b->len<v->last_len)return;
 uint64_t w=DMA_BUF_SYNC_WRITE;
 int synced=ioctl(b->fd,_IOW('b',0,uint64_t),&w)==0;
 memcpy(b->map,v->last,v->last_len);
 if(synced){w=DMA_BUF_SYNC_WRITE_END;ioctl(b->fd,_IOW('b',0,uint64_t),&w);}
}
static void add_buffer(View *v, Buffer *b){
 if(v->nbuf==v->cap){
  size_t cap=v->cap?v->cap*2:4;
  Buffer **next=realloc(v->bufs,cap*sizeof(*next));
  if(!next)return;
  v->bufs=next;v->cap=cap;
 }
 v->bufs[v->nbuf++]=b;
}
static void remove_buffer(View *v, Buffer *b){
 for(size_t i=0;i<v->nbuf;i++){
  if(v->bufs[i]==b){v->bufs[i]=v->bufs[--v->nbuf];return;}
 }
}
static Entry *create(void *data){
 View *v=data;
 struct allocation { unsigned long len,alignment; unsigned mask,flags; int handle; } alloc={v->pitch*v->height,4096,1<<10,0,0};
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
 struct wpe_dmabuf_pool_entry_init info={.width=v->width,.height=v->height,.format=DRM_FORMAT_ABGR8888,.num_planes=1,.fds={b->fd,-1,-1,-1},.strides={v->pitch}};
 Entry *e=wpe_dmabuf_pool_entry_create(&info);
 if(!e){munmap(b->map,b->len);close(b->fd);free(b);return NULL;}
 wpe_dmabuf_pool_entry_set_user_data(e,b);
 add_buffer(v,b);
 seed_buffer(v,b);
 return e;
}
static void destroy(void *data,Entry *e){
 View *v=data;Buffer *b=wpe_dmabuf_pool_entry_get_user_data(e);
 remove_buffer(v,b);
 munmap(b->map,b->len);close(b->fd);free(b);wpe_dmabuf_pool_entry_destroy(e);
}
static void commit(void *data,Entry *e){
 View *v=data;Buffer *b=wpe_dmabuf_pool_entry_get_user_data(e);
 uint64_t flags=DMA_BUF_SYNC_READ;
 if(ioctl(b->fd,_IOW('b',0,uint64_t),&flags)==0){
  // WebKit renders into the ION buffer through EGL and commits only a
  // completed frame; CPU access is bracketed by DMA-BUF read sync.
  v->frame(v->data,b->map,v->width,v->height,v->pitch);
  if(!v->last){v->last_len=(size_t)v->pitch*v->height;v->last=calloc(1,v->last_len);}
  if(v->last&&v->last_len)memcpy(v->last,b->map,v->last_len);
  flags=DMA_BUF_SYNC_READ_END;ioctl(b->fd,_IOW('b',0,uint64_t),&flags);
  // Every pool entry must retain the complete latest frame: WebKit does
  // damage-only repaints into recycled buffers, so untouched regions would
  // otherwise expose stale/blank tiles once an animation stops.
  if(v->last&&v->last_len){
   for(size_t i=0;i<v->nbuf;i++){
    if(v->bufs[i]!=b)seed_buffer(v,v->bufs[i]);
   }
  }
 }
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
void redfin_destroy(View *v){wpe_view_backend_dmabuf_pool_fdo_destroy(v->pool);free(v->bufs);free(v->last);free(v);}
