// Report the size of the GLX or EGL drawable the game presents.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include "report.h"

#define EXPORT __attribute__((visibility("default")))
#define MIN_AREA (320u * 180u)

typedef void* (*PFN_getproc)(const char*);
typedef void (*PFN_glXSwapBuffers)(void*, unsigned long);
typedef void* (*PFN_glXGetCurrentContext)(void);
typedef unsigned long (*PFN_glXGetCurrentDrawable)(void);
typedef void (*PFN_glXQueryDrawable)(void*, unsigned long, int, unsigned int*);
typedef unsigned (*PFN_eglSwapBuffers)(void*, void*);
typedef unsigned (*PFN_eglSwapBuffersWithDamage)(void*, void*, const int*, int);
typedef void* (*PFN_eglGetCurrentContext)(void);
typedef void* (*PFN_eglGetCurrentSurface)(int);
typedef unsigned (*PFN_eglQuerySurface)(void*, void*, int, int*);
typedef unsigned (*PFN_eglQueryContext)(void*, void*, int, int*);
#define GLX_WIDTH 0x801D
#define GLX_HEIGHT 0x801E
#define EGL_WIDTH 0x3057
#define EGL_HEIGHT 0x3056
#define EGL_DRAW 0x3059
typedef void* (*PFN_dlsym)(void*, const char*);
static PFN_dlsym real_dlsym_ptr;
static pthread_once_t g_dlsym_once = PTHREAD_ONCE_INIT;

static void find_real_dlsym(void) {
	// dlsym moved into libc with glibc 2.34; older ones keep it in libdl.
	static const char* const versions[] = {"GLIBC_2.34", "GLIBC_2.2.5", "GLIBC_2.0", NULL};
	for (int i = 0; versions[i] && !real_dlsym_ptr; i++) real_dlsym_ptr = (PFN_dlsym)dlvsym(RTLD_NEXT, "dlsym", versions[i]);
}
static void* real_dlsym(void* handle, const char* name) {
	pthread_once(&g_dlsym_once, find_real_dlsym);
	return real_dlsym_ptr ? real_dlsym_ptr(handle, name) : NULL;
}

// The game's real functions, learnt from whichever path it used to reach them.
static struct {
	PFN_glXSwapBuffers          glXSwapBuffers;
	PFN_getproc                 glXGetProcAddress;
	PFN_getproc                 glXGetProcAddressARB;
	PFN_eglSwapBuffers          eglSwapBuffers;
	PFN_eglSwapBuffersWithDamage eglSwapBuffersWithDamageKHR;
	PFN_eglSwapBuffersWithDamage eglSwapBuffersWithDamageEXT;
	PFN_getproc                 eglGetProcAddress;
} R;

EXPORT void          glXSwapBuffers(void* dpy, unsigned long drawable);
EXPORT void*         glXGetProcAddress(const char* name);
EXPORT void*         glXGetProcAddressARB(const char* name);
EXPORT unsigned      eglSwapBuffers(void* dpy, void* surface);
EXPORT void*         eglGetProcAddress(const char* name);
static unsigned      mygs_eglSwapBuffersWithDamageKHR(void* dpy, void* surface, const int* rects, int n);
static unsigned      mygs_eglSwapBuffersWithDamageEXT(void* dpy, void* surface, const int* rects, int n);

static bool from_dispatch(void* real);

// The real function from the library the game uses (libGL, libGLX, libEGL), never from a
// vendor driver that also exports GL names (Mesa does), whatever the load order.
static void* library_symbol(const char* const* libraries, const char* name, void* ours) {
	for (int i = 0; libraries[i]; i++) {
		void* h = dlopen(libraries[i], RTLD_LAZY | RTLD_NOLOAD);
		if (!h) continue;
		void* f = real_dlsym(h, name);
		dlclose(h);
		if (f && f != ours) return f;
	}
	void* f = real_dlsym(RTLD_NEXT, name);
	return f && f != ours && from_dispatch(f) ? f : NULL;
}
static const char* const GLX_LIBS[] = {"libGLX.so.0", "libGL.so.1", NULL};
static const char* const EGL_LIBS[] = {"libEGL.so.1", NULL};

static void* glx_proc(const char* name) {
	if (!R.glXGetProcAddressARB) R.glXGetProcAddressARB = (PFN_getproc)library_symbol(GLX_LIBS, "glXGetProcAddressARB", (void*)glXGetProcAddressARB);
	if (!R.glXGetProcAddress) R.glXGetProcAddress = (PFN_getproc)library_symbol(GLX_LIBS, "glXGetProcAddress", (void*)glXGetProcAddress);
	PFN_getproc gpa = R.glXGetProcAddressARB ? R.glXGetProcAddressARB : R.glXGetProcAddress;
	return gpa ? gpa(name) : NULL;
}
static void* egl_proc(const char* name) {
	if (!R.eglGetProcAddress) R.eglGetProcAddress = (PFN_getproc)library_symbol(EGL_LIBS, "eglGetProcAddress", (void*)eglGetProcAddress);
	void* f = R.eglGetProcAddress ? R.eglGetProcAddress(name) : NULL;
	// EGL 1.4 drivers return NULL for core EGL functions.
	return f || strncmp(name, "egl", 3) != 0 ? f : library_symbol(EGL_LIBS, name, NULL);
}

enum Api { API_GLX, API_EGL };

static struct {
    pthread_mutex_t mu;
    char report[4096];
    void* owner_dpy;
    uintptr_t owner_drawable;
    uint64_t owner_area, owner_seen;
    uint32_t rep_w, rep_h;
} C = { .mu = PTHREAD_MUTEX_INITIALIZER };

static uint64_t mono_ns(void) {
	struct timespec t;
	clock_gettime(CLOCK_MONOTONIC, &t);
	return (uint64_t)t.tv_sec * 1000000000ull + (uint64_t)t.tv_nsec;
}

// Size of the drawable being swapped; false when it is not the current one.
static bool drawable_size(int api, void* dpy, uintptr_t drawable, uint32_t* w, uint32_t* h) {
	if (api == API_GLX) {
		static _Thread_local PFN_glXGetCurrentDrawable current;
        static _Thread_local PFN_glXQueryDrawable query;
        if (!current) current = (PFN_glXGetCurrentDrawable)glx_proc("glXGetCurrentDrawable");
        if (!query) query = (PFN_glXQueryDrawable)glx_proc("glXQueryDrawable");
        if (!current || !query || current() != drawable) return false;
		unsigned int a = 0, b = 0;
		query(dpy, drawable, GLX_WIDTH, &a);
		query(dpy, drawable, GLX_HEIGHT, &b);
		*w = a, *h = b;
	} else {
		static _Thread_local PFN_eglGetCurrentSurface current;
        static _Thread_local PFN_eglQuerySurface query;
        if (!current) current = (PFN_eglGetCurrentSurface)egl_proc("eglGetCurrentSurface");
        if (!query) query = (PFN_eglQuerySurface)egl_proc("eglQuerySurface");
        if (!current || !query || (uintptr_t)current(EGL_DRAW) != drawable) return false;
		int a = 0, b = 0;
		if (!query(dpy, (void*)drawable, EGL_WIDTH, &a) || !query(dpy, (void*)drawable, EGL_HEIGHT, &b) || a <= 0 || b <= 0)
			return false;
		*w = (uint32_t)a, *h = (uint32_t)b;
	}
	return *w > 0 && *h > 0;
}

// Writes the report when the followed drawable's size changes (with C.mu held).
static void report_size(uint32_t w, uint32_t h) {
	if (w == C.rep_w && h == C.rep_h) return;
	if (write_report(C.report, "gl", w, h)) {
		C.rep_w = w;
		C.rep_h = h;
	}
}

// Before the real swap, with the swapped drawable current.
static void on_swap(int api, void* dpy, uintptr_t drawable) {
    if (!C.report[0]) return;
    uint32_t sw, sh;
    if (!drawable_size(api, dpy, drawable, &sw, &sh)) return;
	uint64_t now  = mono_ns();
	uint64_t area = (uint64_t)sw * sh;
	if (area < MIN_AREA) return;

	pthread_mutex_lock(&C.mu);
	// Follow one drawable: the first big one, replaced by a clearly larger one or
	// when it has not been swapped for a second.
	if (C.owner_drawable != drawable || C.owner_dpy != dpy) {
		if (C.owner_drawable && area * 2 <= C.owner_area * 3 && now - C.owner_seen < 1000000000ull) {
			pthread_mutex_unlock(&C.mu);
			return;
		}
		C.owner_dpy      = dpy;
		C.owner_drawable = drawable;
	}
	C.owner_area = area;
	C.owner_seen = now;
	report_size(sw, sh);
	pthread_mutex_unlock(&C.mu);
}

// ------------------------------------------------------------------ hooks

EXPORT void glXSwapBuffers(void* dpy, unsigned long drawable) {
	if (!R.glXSwapBuffers) R.glXSwapBuffers = (PFN_glXSwapBuffers)library_symbol(GLX_LIBS, "glXSwapBuffers", (void*)glXSwapBuffers);
	if (!R.glXSwapBuffers) return;
	on_swap(API_GLX, dpy, (uintptr_t)drawable);
	R.glXSwapBuffers(dpy, drawable);
}

EXPORT unsigned eglSwapBuffers(void* dpy, void* surface) {
	if (!R.eglSwapBuffers) R.eglSwapBuffers = (PFN_eglSwapBuffers)library_symbol(EGL_LIBS, "eglSwapBuffers", (void*)eglSwapBuffers);
	if (!R.eglSwapBuffers) return 0;
	on_swap(API_EGL, dpy, (uintptr_t)surface);
	return R.eglSwapBuffers(dpy, surface);
}

static unsigned mygs_eglSwapBuffersWithDamageKHR(void* dpy, void* surface, const int* rects, int n) {
	if (!R.eglSwapBuffersWithDamageKHR) return 0;
	on_swap(API_EGL, dpy, (uintptr_t)surface);
	return R.eglSwapBuffersWithDamageKHR(dpy, surface, rects, n);
}
static unsigned mygs_eglSwapBuffersWithDamageEXT(void* dpy, void* surface, const int* rects, int n) {
	if (!R.eglSwapBuffersWithDamageEXT) return 0;
	on_swap(API_EGL, dpy, (uintptr_t)surface);
	return R.eglSwapBuffersWithDamageEXT(dpy, surface, rects, n);
}

// Whether `real` belongs to the library a game calls (libGL, libGLX, libEGL), not to a
// vendor driver (libGLX_nvidia, libEGL_mesa) looking up its own symbols.
static bool from_dispatch(void* real) {
	Dl_info info;
	if (!dladdr(real, &info) || !info.dli_fname) return false;
	const char* base = strrchr(info.dli_fname, '/');
	base             = base ? base + 1 : info.dli_fname;
	return strncmp(base, "libGL.so", 8) == 0 || strncmp(base, "libGLX.so", 9) == 0 || strncmp(base, "libEGL.so", 9) == 0;
}

// What a lookup of `name` should return instead of `real`, or NULL to keep it.
static void* intercept(const char* name, void* real) {
	if (!real || !name || (name[0] != 'g' && name[0] != 'e')) return NULL;
	if (strncmp(name, "glX", 3) != 0 && strncmp(name, "egl", 3) != 0) return NULL;
	if (!from_dispatch(real)) return NULL;
	if (strcmp(name, "glXSwapBuffers") == 0) {
		if (real != (void*)glXSwapBuffers) R.glXSwapBuffers = (PFN_glXSwapBuffers)real;
		return (void*)glXSwapBuffers;
	}
	if (strcmp(name, "glXGetProcAddress") == 0) {
		if (real != (void*)glXGetProcAddress) R.glXGetProcAddress = (PFN_getproc)real;
		return (void*)glXGetProcAddress;
	}
	if (strcmp(name, "glXGetProcAddressARB") == 0) {
		if (real != (void*)glXGetProcAddressARB) R.glXGetProcAddressARB = (PFN_getproc)real;
		return (void*)glXGetProcAddressARB;
	}
	if (strcmp(name, "eglSwapBuffers") == 0) {
		if (real != (void*)eglSwapBuffers) R.eglSwapBuffers = (PFN_eglSwapBuffers)real;
		return (void*)eglSwapBuffers;
	}
	if (strcmp(name, "eglGetProcAddress") == 0) {
		if (real != (void*)eglGetProcAddress) R.eglGetProcAddress = (PFN_getproc)real;
		return (void*)eglGetProcAddress;
	}
	if (strcmp(name, "eglSwapBuffersWithDamageKHR") == 0) {
		R.eglSwapBuffersWithDamageKHR = (PFN_eglSwapBuffersWithDamage)real;
		return (void*)mygs_eglSwapBuffersWithDamageKHR;
	}
	if (strcmp(name, "eglSwapBuffersWithDamageEXT") == 0) {
		R.eglSwapBuffersWithDamageEXT = (PFN_eglSwapBuffersWithDamage)real;
		return (void*)mygs_eglSwapBuffersWithDamageEXT;
	}
	return NULL;
}

EXPORT void* glXGetProcAddressARB(const char* name) {
	if (!R.glXGetProcAddressARB)
		R.glXGetProcAddressARB = (PFN_getproc)library_symbol(GLX_LIBS, "glXGetProcAddressARB", (void*)glXGetProcAddressARB);
	void* real = R.glXGetProcAddressARB ? R.glXGetProcAddressARB(name) : NULL;
	void* ours = intercept(name, real);
	return ours ? ours : real;
}
EXPORT void* glXGetProcAddress(const char* name) {
	if (!R.glXGetProcAddress) R.glXGetProcAddress = (PFN_getproc)library_symbol(GLX_LIBS, "glXGetProcAddress", (void*)glXGetProcAddress);
	void* real = R.glXGetProcAddress ? R.glXGetProcAddress(name) : NULL;
	void* ours = intercept(name, real);
	return ours ? ours : real;
}
EXPORT void* eglGetProcAddress(const char* name) {
	if (!R.eglGetProcAddress) R.eglGetProcAddress = (PFN_getproc)library_symbol(EGL_LIBS, "eglGetProcAddress", (void*)eglGetProcAddress);
	void* real = R.eglGetProcAddress ? R.eglGetProcAddress(name) : NULL;
	void* ours = intercept(name, real);
	return ours ? ours : real;
}

__attribute__((constructor)) static void mygs_gl_report_load(void) {
	pthread_once(&g_dlsym_once, find_real_dlsym);
    const char* report = getenv("MYGS_VK_REPORT");
    if (report && *report && strlen(report) < sizeof C.report && !comm_blocked())
        memcpy(C.report, report, strlen(report) + 1);
}

static bool hooked_name(const char* name) {
	static const char* const names[] = {"glXSwapBuffers", "glXGetProcAddress", "glXGetProcAddressARB",
	                                    "eglSwapBuffers", "eglGetProcAddress", "eglSwapBuffersWithDamageKHR",
	                                    "eglSwapBuffersWithDamageEXT", NULL};
	if (name[0] != 'g' && name[0] != 'e') return false;
	for (int i = 0; names[i]; i++)
		if (strcmp(name, names[i]) == 0) return true;
	return false;
}

// Games and SDL open libGL privately and look the swap up with dlsym on that handle,
// which a preloaded symbol cannot replace. Every other lookup is a tail call, so the real
// dlsym sees the caller's return address: RTLD_NEXT and RTLD_DEFAULT keep the caller's
// scope (NVIDIA's EGL platform libraries depend on it).
EXPORT void* dlsym(void* handle, const char* name) {
	// Another library's constructor may look symbols up before ours ran.
	if (!real_dlsym_ptr) pthread_once(&g_dlsym_once, find_real_dlsym);
	if (!C.report[0] || handle == RTLD_NEXT || !hooked_name(name)) return real_dlsym_ptr(handle, name);
	void* real = real_dlsym_ptr(handle, name);
	void* ours = intercept(name, real);
	return ours ? ours : real;
}
