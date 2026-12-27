extern void *mmap(void *,unsigned long,int,int,int,long);
extern long read(int,void*,unsigned long),write(int,const void*,unsigned long);
extern void *memcpy(void*,const void*,unsigned long);
FN(unsigned,glCreateShader,(int))
FN(void,glShaderSource,(unsigned,int,const char **,const int *))
FN(void,glCompileShader,(unsigned))
FN(unsigned,glCreateProgram,(void))
FN(void,glAttachShader,(unsigned,unsigned))
FN(void,glLinkProgram,(unsigned))
FN(void,glGetProgramiv,(unsigned,unsigned,int *))
FN(void,glGetShaderInfoLog,(unsigned,int,int*,char*))
FN(void,glUseProgram,(unsigned))
FN(void,glGenBuffers,(int,unsigned*))
FN(void,glBindBuffer,(unsigned,unsigned))
FN(void,glBindBufferBase,(unsigned,unsigned,unsigned))
FN(void,glBufferData,(unsigned,long,const void*,unsigned))
FN(void,glBufferSubData,(unsigned,long,long,const void*))
FN(void*,glMapBufferRange,(unsigned,long,long,unsigned))
FN(unsigned char,glUnmapBuffer,(unsigned))
FN(void,glMemoryBarrier,(unsigned))
FN(void,glDispatchCompute,(unsigned,unsigned,unsigned))
FN(unsigned,glGetError,(void))
const char *src="#version 310 es\n"
  "layout(local_size_x=64) in;"
  "layout(std430,binding=0) readonly buffer InputData {uint inputs[];};"
  "layout(std430,binding=1) writeonly buffer OutputData {uint outputs[];};"
  "void main(){uint i=gl_GlobalInvocationID.x; uint c=inputs[i];"
  "c=(c&0xff00ff00u)|((c&255u)<<16u)|((c>>16u)&255u);"
  "outputs[i]=c;}";
unsigned shader=glCreateShader(0x91B9),program=glCreateProgram();
glShaderSource(shader,1,&src,0);glCompileShader(shader);glAttachShader(program,shader);glLinkProgram(program);
int linked=0;glGetProgramiv(program,0x8B82,&linked);
if(!linked){char log[2048]={0};glGetShaderInfoLog(shader,2048,0,log);dprintf(2,"shader: %s err %x\n",log,glGetError());_exit(9);}
glUseProgram(program);
const int ssbo=0x90d2,in=720*1440*4,out=720*1440*4;
unsigned buffers[2];glGenBuffers(2,buffers);
for(int i=0;i<2;i++){
 glBindBuffer(ssbo,buffers[i]);glBufferData(ssbo,i?out:in,0,i?0x88e1:0x88e0);
 glBindBufferBase(ssbo,i,buffers[i]);
}
#ifdef REDFIN_HYBRIS
extern void *next_pixels(void);
extern void accept_pixels(const void *);
void *pixels;
while((pixels=next_pixels())){
 const int bytes=out/8;
#else
void *pixels=mmap(0,out,3,1,3,0);if(pixels==(void*)-1||glGetError())_exit(10);
char request;
while(read(0,&request,1)==1 && (request=='F'||request=='H')){
 const int bytes=request=='H'?out/8:out;
#endif
 glBindBuffer(ssbo,buffers[0]);glBufferSubData(ssbo,0,bytes,pixels);
 // One invocation per BGRA pixel. Make shader writes visible to glMapBufferRange.
 glDispatchCompute(bytes/(4*64),1,1);glMemoryBarrier(0x200);
 glBindBuffer(ssbo,buffers[1]);void *mapped=glMapBufferRange(ssbo,0,bytes,1);
 if(!mapped)_exit(11);
#ifdef REDFIN_HYBRIS
 accept_pixels(mapped);
 if(!glUnmapBuffer(ssbo)||glGetError())_exit(12);
#else
 memcpy(pixels,mapped,bytes);
 if(!glUnmapBuffer(ssbo)||glGetError()||write(1,"P",1)!=1)_exit(12);
#endif
}
