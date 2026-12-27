#ifdef REDFIN_HYBRIS
#define dlopen android_dlopen
#define dlsym android_dlsym
#define dlerror android_dlerror
#define _start redfin_probe
#endif
extern void *dlopen(const char*,int),*dlsym(void*,const char*);
extern char *dlerror(void);
extern int dprintf(int,const char*,...);
extern void _exit(int);
void _start(void){
void *l=dlopen("/vendor/lib64/egl/libEGL_mtk.so",2);
if(!l){dprintf(2,"load: %s\n",dlerror());_exit(1);}
void *(*get)(void*)=dlsym(l,"eglGetDisplay");int (*init)(void*,int*,int*)=dlsym(l,"eglInitialize");int (*err)(void)=dlsym(l,"eglGetError");
dprintf(2,"get=%p init=%p\n",get,init);if(!get||!init)_exit(2);
void *d=get(0);dprintf(2,"display=%p err=%x\n",d,err());int a=0,b=0,ok=init(d,&a,&b);dprintf(2,"EGL %d.%d success=%d err=%x\n",a,b,ok,err());
if(!ok)_exit(3);
#define FN(ret,n,params) ret (*n) params=dlsym(l,#n);if(!n){dprintf(2,"missing "#n"\n");_exit(4);}
FN(int,eglChooseConfig,(void*,int*,void**,int,int*))
FN(void*,eglCreatePbufferSurface,(void*,void*,int*))
FN(void*,eglCreateContext,(void*,void*,void*,int*))
FN(int,eglMakeCurrent,(void*,void*,void*,void*))
int width=16,height=16;
int attrs[]={0x3033,1,0x3040,4,0x3024,8,0x3023,8,0x3022,8,0x3038},sz[]={0x3057,width,0x3056,height,0x3038},ver[]={0x3098,2,0x3038},n=0;
#ifdef REDFIN_PRESENT
ver[1]=3; // GLES compute dispatch; the pbuffer is only for the startup probe.
#endif
void *cfg=0;if(!eglChooseConfig(d,attrs,&cfg,1,&n)||!n)_exit(5);
void *surf=eglCreatePbufferSurface(d,cfg,sz),*ctx=eglCreateContext(d,cfg,0,ver);
if(!eglMakeCurrent(d,surf,surf,ctx)||!surf||!ctx){dprintf(2,"context failed %x\n",err());_exit(6);}
l=dlopen("/vendor/lib64/egl/libGLESv2_mtk.so",2);if(!l){dprintf(2,"%s\n",dlerror());_exit(7);}
FN(const char*,glGetString,(int))
FN(void,glClearColor,(float,float,float,float))
FN(void,glClear,(int))
FN(void,glReadPixels,(int,int,int,int,int,int,void*))
unsigned char pixel[4]={0};glClearColor(1,0,1,1);glClear(0x4000);glReadPixels(0,0,1,1,0x1908,0x1401,pixel);
dprintf(2,"renderer=%s pixel=%d,%d,%d\n",glGetString(0x1f01),pixel[0],pixel[1],pixel[2]);
if(pixel[0]!=255||pixel[1]!=0||pixel[2]!=255)_exit(8);
#ifdef REDFIN_HYBRIS
#include "dmabuf.inc"
#endif
#ifdef REDFIN_PRESENT
#include "present.inc"
#endif
_exit(0);
}
