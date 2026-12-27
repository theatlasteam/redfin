#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdint.h>
#include <wpe/unstable/fdo-dmabuf.h>
extern void *webkit_web_view_backend_new(void*,void*,void*),*webkit_web_view_new(void*),*webkit_web_view_get_settings(void*);
extern void webkit_web_view_load_html(void*,const char*,const char*),webkit_settings_set_enable_webgl(void*,int),webkit_settings_set_enable_2d_canvas_acceleration(void*,int);
extern const char *webkit_web_view_get_title(void*);
extern void *g_main_loop_new(void*,int);
extern void g_main_loop_run(void*);
extern unsigned long g_signal_connect_data(void*,const char*,void*,void*,void*,int);
static struct wpe_view_backend_dmabuf_pool_fdo *pool;
typedef struct wpe_dmabuf_pool_entry Entry;
static Entry *create(void *unused){
 struct allocation { unsigned long len,alignment; unsigned mask,flags; int handle; } alloc={736*4*1440,4096,1<<10,0,0};
 struct share { int handle,fd; } shared;
 int ion=open("/dev/ion",O_RDWR|O_CLOEXEC);
 if(ion<0||ioctl(ion,_IOWR('I',0,struct allocation),&alloc)<0)_exit(21);
 shared.handle=alloc.handle;
 if(ioctl(ion,_IOWR('I',4,struct share),&shared)<0)_exit(22);
 ioctl(ion,_IOWR('I',1,int),&alloc.handle);close(ion);
 struct wpe_dmabuf_pool_entry_init info={.width=720,.height=1440,.format=0x34324241,.num_planes=1,.fds={shared.fd,-1,-1,-1},.strides={2944}};
 Entry *entry=wpe_dmabuf_pool_entry_create(&info);
 if(!entry)_exit(23);
 wpe_dmabuf_pool_entry_set_user_data(entry,(void*)(intptr_t)shared.fd);
 fprintf(stderr,"created ION entry fd=%d\n",shared.fd);return entry;
}
static void destroy(void *unused,Entry *e){wpe_dmabuf_pool_entry_destroy(e);}
static void commit(void *unused,Entry *e){
 int fd=(intptr_t)wpe_dmabuf_pool_entry_get_user_data(e);
 
 unsigned *p=mmap(0,2944*1440,PROT_READ,MAP_SHARED,fd,0);
 if(p==MAP_FAILED)_exit(24);
 uint64_t sync=1;if(ioctl(fd,_IOW('b',0,uint64_t),&sync)<0)_exit(25);
 unsigned a=p[736*80+80],b=p[736*720+360],c=p[736*1360+80];
 sync=5;ioctl(fd,_IOW('b',0,uint64_t),&sync);munmap(p,2944*1440);
 fprintf(stderr,"WebKit frame: %08x %08x %08x\n",a,b,c);
 wpe_view_backend_dmabuf_pool_fdo_dispatch_frame_complete(pool);
 wpe_view_backend_dmabuf_pool_fdo_dispatch_release_entry(pool,e);
}
static void title(void *v,void *p,void *data){fprintf(stderr,"Page: %s\n",webkit_web_view_get_title(v));}
int main(){
 if(!wpe_loader_init("libWPEBackend-fdo-1.0.so.1")||!wpe_fdo_initialize_dmabuf())return 2;
 static const struct wpe_view_backend_dmabuf_pool_fdo_client client={create,destroy,commit};
 pool=wpe_view_backend_dmabuf_pool_fdo_create(&client,NULL,720,1440);
 struct wpe_view_backend *backend=wpe_view_backend_dmabuf_pool_fdo_get_view_backend(pool);
 void *v=webkit_web_view_new(webkit_web_view_backend_new(backend,NULL,NULL));
 wpe_view_backend_add_activity_state(backend,7);
 void *settings=webkit_web_view_get_settings(v);
 webkit_settings_set_enable_webgl(settings,1);webkit_settings_set_enable_2d_canvas_acceleration(settings,1);
 g_signal_connect_data(v,"notify::title",title,NULL,NULL,0);
 webkit_web_view_load_html(v,"<style>body{background:#00ff00;margin:0}canvas{background:blue}</style><canvas width=240 height=240></canvas><script>setInterval(()=>document.body.style.background=document.body.style.background==='red'?'lime':'red',400);document.title='started';try{let g=document.querySelector('canvas').getContext('webgl');g.clearColor(1,0,0,1);g.clear(g.COLOR_BUFFER_BIT);let p=new Uint8Array(4);g.readPixels(1,1,1,1,g.RGBA,g.UNSIGNED_BYTE,p);document.title='webgl '+p+' '+g.getParameter(g.RENDERER)}catch(e){document.title='failed '+e}</script>",NULL);
 g_main_loop_run(g_main_loop_new(NULL,0));
}
