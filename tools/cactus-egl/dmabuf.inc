// Cactus 4.9 legacy ION ABI. Only allocate private offscreen memory.
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <fcntl.h>
#include <unistd.h>
struct allocation { unsigned long len,alignment; unsigned mask,flags; int handle; };
struct share { int handle,fd; };
const int pitch=736*4, height_px=1440;
int ion=open("/dev/ion",O_RDWR|O_CLOEXEC);
struct allocation alloc={pitch*height_px,4096,1u<<10,0,0};
if(ion<0||ioctl(ion,_IOWR('I',0,struct allocation),&alloc)<0)_exit(21);
struct share shared={alloc.handle,-1};
if(ioctl(ion,_IOWR('I',4,struct share),&shared)<0)_exit(22);
ioctl(ion,_IOWR('I',1,int),&alloc.handle);
close(ion);
// EGL_LINUX_DMA_BUF_EXT, single-plane DRM_FORMAT_ABGR8888.
int image_attrs[]={0x3057,720,0x3056,height_px,0x3271,0x34324241,
                   0x3272,shared.fd,0x3273,0,0x3274,pitch,0x3038};
void *egl=android_dlopen("/vendor/lib64/egl/libEGL_mtk.so",2);
void *(*proc)(const char*)=android_dlsym(egl,"eglGetProcAddress");
if(!proc)_exit(23);
void *(*create)(void*,void*,int,void*,int*)=proc("eglCreateImageKHR");
void (*target)(int,void*)=proc("glEGLImageTargetTexture2DOES");
int (*destroy)(void*,void*)=proc("eglDestroyImageKHR");
if(!create||!target||!destroy)_exit(24);
void *image=create(d,0,0x3270,0,image_attrs);
if(!image){dprintf(2,"dma-buf import error: %x\n",err());_exit(25);}
FN(void,glGenTextures,(int,unsigned*))
FN(void,glBindTexture,(unsigned,unsigned))
FN(void,glGenFramebuffers,(int,unsigned*))
FN(void,glBindFramebuffer,(unsigned,unsigned))
FN(void,glFramebufferTexture2D,(unsigned,unsigned,unsigned,unsigned,int))
FN(unsigned,glCheckFramebufferStatus,(unsigned))
FN(void,glFinish,(void))
unsigned texture,framebuffer;
glGenTextures(1,&texture);glBindTexture(0xde1,texture);target(0xde1,image);
glGenFramebuffers(1,&framebuffer);glBindFramebuffer(0x8d40,framebuffer);
glFramebufferTexture2D(0x8d40,0x8ce0,0xde1,texture,0);
unsigned status=glCheckFramebufferStatus(0x8d40);
if(status!=0x8cd5){dprintf(2,"framebuffer incomplete: %x\n",status);_exit(26);}
FN(void,glEnable,(unsigned))
FN(void,glScissor,(int,int,int,int))
glClearColor(0,1,1,1);glClear(0x4000);
glEnable(0xc11);glScissor(719,height_px-1,1,1);
glClearColor(1,0,0,1);glClear(0x4000);glFinish();
unsigned *map=mmap(0,alloc.len,PROT_READ,MAP_SHARED,shared.fd,0);
if(map==MAP_FAILED)_exit(27);
struct sync_flags { unsigned long long flags; } access_flags={1};
if(ioctl(shared.fd,_IOW('b',0,struct sync_flags),&access_flags)<0)_exit(28);
unsigned first=map[0],last=map[(height_px-1)*736+719];
access_flags.flags=5;ioctl(shared.fd,_IOW('b',0,struct sync_flags),&access_flags);
dprintf(2,"ION 720x1440 pitch=%d first=%08x last=%08x\n",pitch,first,last);
munmap(map,alloc.len);destroy(d,image);close(shared.fd);
if(first!=0xffffff00||last!=0xff0000ff)_exit(29);
