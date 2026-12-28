#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>

#ifndef EGL_PLATFORM_SURFACELESS_MESA
#define EGL_PLATFORM_SURFACELESS_MESA 0x31DD
#endif
static void dump_gl(void)
{
   const char *v = (const char *)glGetString(GL_VENDOR);
   const char *r = (const char *)glGetString(GL_RENDERER);
   const char *ver = (const char *)glGetString(GL_VERSION);
   const char *sl = (const char *)glGetString(GL_SHADING_LANGUAGE_VERSION);
   printf("GL_VENDOR    = %s\n", v ? v : "(null)");
   printf("GL_RENDERER  = %s\n", r ? r : "(null)");
   printf("GL_VERSION   = %s\n", ver ? ver : "(null)");
   printf("GLSL_VERSION = %s\n", sl ? sl : "(null)");
}

static const char *vs_src =
   "#version 100\n"
   "attribute vec2 pos;\n"
   "void main() { gl_Position = vec4(pos, 0.0, 1.0); }\n";

static const char *fs_src =
   "#version 100\n"
   "precision mediump float;\n"
   "uniform vec4 color;\n"
   "void main() { gl_FragColor = color; }\n";


static GLuint compile(GLenum type, const char *src)
{
   GLuint s = glCreateShader(type);
   GLint ok = 0;
   glShaderSource(s, 1, &src, NULL);
   glCompileShader(s);
   glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
   if (!ok) {
      char log[1024];
      glGetShaderInfoLog(s, sizeof log, NULL, log);
      fprintf(stderr, "shader compile failed: %s\n", log);
      return 0;
   }
   return s;
}

int main(void)
{
   EGLDisplay dpy = EGL_NO_DISPLAY;
   EGLint major = 0, minor = 0;
   const char *plat = getenv("EGL_PLATFORM");
   PFNEGLGETPLATFORMDISPLAYEXTPROC get_platform_display =
      (PFNEGLGETPLATFORMDISPLAYEXTPROC)eglGetProcAddress("eglGetPlatformDisplayEXT");

   if (plat && get_platform_display &&
       (!strcmp(plat, "surfaceless") || !strcmp(plat, "android"))) {
      EGLenum p = !strcmp(plat, "surfaceless") ? EGL_PLATFORM_SURFACELESS_MESA
                                              : EGL_PLATFORM_ANDROID_KHR;
      dpy = get_platform_display(p, EGL_DEFAULT_DISPLAY, NULL);
      printf("eglGetPlatformDisplayEXT(0x%x) -> %p\n", p, (void *)dpy);
   }
   if (dpy == EGL_NO_DISPLAY) {
      dpy = eglGetDisplay(EGL_DEFAULT_DISPLAY);
      printf("eglGetDisplay(EGL_DEFAULT_DISPLAY) -> %p\n", (void *)dpy);
   }
   if (dpy == EGL_NO_DISPLAY) {
      fprintf(stderr, "FAIL: no EGL display\n");
      return 2;
   }

   if (!eglInitialize(dpy, &major, &minor)) {
      fprintf(stderr, "FAIL: eglInitialize: 0x%04x\n", eglGetError());
      return 3;
   }
   printf("EGL %d.%d  vendor=%s\n", major, minor,
          eglQueryString(dpy, EGL_VENDOR));
   printf("EGL_VERSION   = %s\n", eglQueryString(dpy, EGL_VERSION));
   printf("EGL_CLIENT_EXTENSIONS = %s\n",
          eglQueryString(EGL_NO_DISPLAY, EGL_EXTENSIONS));
   printf("EGL_EXTENSIONS = %.400s\n", eglQueryString(dpy, EGL_EXTENSIONS));

   if (!eglBindAPI(EGL_OPENGL_ES_API)) {
      fprintf(stderr, "FAIL: eglBindAPI: 0x%04x\n", eglGetError());
      return 4;
   }

   static const EGLint cfg_attr[] = {
      EGL_SURFACE_TYPE, EGL_PBUFFER_BIT,
      EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
      EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8,
      EGL_NONE
   };
   EGLConfig cfg;
   EGLint ncfg = 0;
   if (!eglChooseConfig(dpy, cfg_attr, &cfg, 1, &ncfg) || ncfg < 1) {
      /* surfaceless / Android configs often have no pbuffer bit; retry. */
      static const EGLint cfg_attr2[] = {
         EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
         EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, 8,
         EGL_NONE
      };
      fprintf(stderr, "note: no pbuffer config, retrying without surface type\n");
      if (!eglChooseConfig(dpy, cfg_attr2, &cfg, 1, &ncfg) || ncfg < 1) {
         fprintf(stderr, "FAIL: eglChooseConfig: 0x%04x\n", eglGetError());
         return 5;
      }
   }

   static const EGLint ctx_attr[] = { EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE };
   EGLContext ctx = eglCreateContext(dpy, cfg, EGL_NO_CONTEXT, ctx_attr);
   if (ctx == EGL_NO_CONTEXT) {
      fprintf(stderr, "FAIL: eglCreateContext: 0x%04x\n", eglGetError());
      return 6;
   }

   const EGLint w = 64, h = 64;
   static const EGLint pb_attr[] = { EGL_WIDTH, 64, EGL_HEIGHT, 64, EGL_NONE };
   EGLSurface surf = eglCreatePbufferSurface(dpy, cfg, pb_attr);
   if (surf == EGL_NO_SURFACE)
      fprintf(stderr, "note: no pbuffer surface (0x%04x), using "
                      "EGL_KHR_surfaceless_context + FBO\n", eglGetError());

   if (!eglMakeCurrent(dpy, surf, surf, ctx)) {
      if (surf != EGL_NO_SURFACE ||
          !eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, ctx)) {
         fprintf(stderr, "FAIL: eglMakeCurrent: 0x%04x\n", eglGetError());
         return 7;
      }
   }

   dump_gl();

   GLuint fbo = 0, tex = 0;
   if (surf == EGL_NO_SURFACE) {
      glGenFramebuffers(1, &fbo);
      glBindFramebuffer(GL_FRAMEBUFFER, fbo);
      glGenTextures(1, &tex);
      glBindTexture(GL_TEXTURE_2D, tex);
      glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, w, h, 0, GL_RGBA,
                   GL_UNSIGNED_BYTE, NULL);
      glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
                             GL_TEXTURE_2D, tex, 0);
      if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
         fprintf(stderr, "FAIL: FBO incomplete\n");
         return 8;
      }
   }

   GLuint prog = glCreateProgram();
   GLuint vs = compile(GL_VERTEX_SHADER, vs_src);
   GLuint fs = compile(GL_FRAGMENT_SHADER, fs_src);
   if (!vs || !fs)
      return 9;
   glAttachShader(prog, vs);
   glAttachShader(prog, fs);
   glLinkProgram(prog);
   GLint linked = 0;
   glGetProgramiv(prog, GL_LINK_STATUS, &linked);
   if (!linked) {
      char log[1024];
      glGetProgramInfoLog(prog, sizeof log, NULL, log);
      fprintf(stderr, "FAIL: link: %s\n", log);
      return 10;
   }
   glUseProgram(prog);

   static const GLfloat quad[] = { -1, -1, 1, -1, -1, 1, 1, 1 };
   GLint apos = glGetAttribLocation(prog, "pos");
   GLint ucol = glGetUniformLocation(prog, "color");
   glEnableVertexAttribArray(apos);
   glVertexAttribPointer(apos, 2, GL_FLOAT, GL_FALSE, 0, quad);
   glUniform4f(ucol, 0.0f, 1.0f, 0.0f, 1.0f); /* opaque green */

   glViewport(0, 0, w, h);
   glClearColor(0, 0, 0, 1);
   glClear(GL_COLOR_BUFFER_BIT);
   glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
   glFinish();

   uint8_t px[4] = { 0, 0, 0, 0 };
   glReadPixels(w / 2, h / 2, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px);
   printf("readback centre pixel = %02x%02x%02x%02x (expect 00ff00ff)\n",
          px[0], px[1], px[2], px[3]);

   const char *renderer = (const char *)glGetString(GL_RENDERER);
   const char *vendor = (const char *)glGetString(GL_VENDOR);
   if (!renderer || !vendor || strcmp(renderer, "FD512") || strcmp(vendor, "freedreno"))
      return 12;

   eglMakeCurrent(dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
   if (surf != EGL_NO_SURFACE)
      eglDestroySurface(dpy, surf);
   eglDestroyContext(dpy, ctx);
   eglTerminate(dpy);

   if (px[1] != 0xff || px[0] != 0x00 || px[2] != 0x00 || px[3] != 0xff) {
      fprintf(stderr, "FAIL: unexpected pixel\n");
      return 11;
   }
   return 0;
}
