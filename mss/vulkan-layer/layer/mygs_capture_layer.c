// Report the size of the largest presented game swapchain and the program that draws it.
#define _GNU_SOURCE
#include <fcntl.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include "report.h"

#define VK_NO_PROTOTYPES
#include <vulkan/vk_layer.h>

#define EXPORT __attribute__((visibility("default")))
#define MIN_AREA (320u * 180u)

typedef struct Inst {
	void*                                  key;
	VkInstance                             h;
	PFN_vkGetInstanceProcAddr              gipa;
	PFN_vkDestroyInstance                  DestroyInstance;
	struct Inst*                           next;
} Inst;

typedef struct Dev {
    void* key;
    PFN_vkGetDeviceProcAddr gdpa;
    PFN_vkDestroyDevice DestroyDevice;
    PFN_vkQueuePresentKHR QueuePresentKHR;
    PFN_vkCreateSwapchainKHR CreateSwapchainKHR;
    PFN_vkDestroySwapchainKHR DestroySwapchainKHR;
    struct Dev* next;
} Dev;

typedef struct Swap {
    VkSwapchainKHR h;
    Dev* device;
    VkExtent2D extent;
    struct Swap* next;
} Swap;

static pthread_mutex_t g_reg = PTHREAD_MUTEX_INITIALIZER;
static Inst*     g_insts;
static Dev*      g_devs;
static Swap*     g_swaps;

static void* key_of(const void* handle) { return *(void* const*)handle; }

static Inst* inst_for(const void* handle) {
	void* k = key_of(handle);
	pthread_mutex_lock(&g_reg);
	Inst* i = g_insts;
	while (i && i->key != k) i = i->next;
	pthread_mutex_unlock(&g_reg);
	return i;
}
static Dev* dev_for(const void* handle) {
	void* k = key_of(handle);
	pthread_mutex_lock(&g_reg);
	Dev* d = g_devs;
	while (d && d->key != k) d = d->next;
	pthread_mutex_unlock(&g_reg);
	return d;
}
static pthread_once_t report_once = PTHREAD_ONCE_INIT;
static char report_path[4096];
static uint32_t reported_w, reported_h;

static void init_report(void) {
    const char* path = getenv("MYGS_VK_REPORT");
    if (path && *path && strlen(path) < sizeof report_path && !comm_blocked())
        memcpy(report_path, path, strlen(path) + 1);
}

// ------------------------------------------------------------ layer hooks

// Use the largest presented swapchain on this device and publish its size atomically.
static void report_size(Dev* d, const VkPresentInfoKHR* pi) {
    if (!report_path[0]) return;
    pthread_mutex_lock(&g_reg);
    uint32_t w = 0, h = 0;
    for (uint32_t i = 0; i < pi->swapchainCount; i++) {
        for (Swap* s = g_swaps; s; s = s->next) {
            if (s->device != d || s->h != pi->pSwapchains[i]) continue;
            uint64_t area = (uint64_t)s->extent.width * s->extent.height;
            if (area >= MIN_AREA && area > (uint64_t)w * h) {
                w = s->extent.width;
                h = s->extent.height;
            }
            break;
        }
    }
    if (w && (w != reported_w || h != reported_h) && write_report(report_path, "vk", w, h)) {
        reported_w = w;
        reported_h = h;
    }
    pthread_mutex_unlock(&g_reg);
}

static VKAPI_ATTR VkResult VKAPI_CALL mygs_QueuePresentKHR(VkQueue queue, const VkPresentInfoKHR* pi) {
    Dev* d = dev_for(queue);
    if (!d) return VK_ERROR_DEVICE_LOST;
    report_size(d, pi);
    return d->QueuePresentKHR(queue, pi);
}

static VKAPI_ATTR VkResult VKAPI_CALL mygs_CreateSwapchainKHR(VkDevice device, const VkSwapchainCreateInfoKHR* ci,
                                                              const VkAllocationCallbacks* alloc, VkSwapchainKHR* out) {
	Dev* d = dev_for(device);
	if (!d) return VK_ERROR_INITIALIZATION_FAILED;
    VkResult r = d->CreateSwapchainKHR(device, ci, alloc, out);
    if (r != VK_SUCCESS || !report_path[0]) return r;
    Swap* s = calloc(1, sizeof *s);
    if (!s) return r;
    s->h = *out;
    s->device = d;
    s->extent = ci->imageExtent;
	pthread_mutex_lock(&g_reg);
	s->next = g_swaps;
	g_swaps = s;
	pthread_mutex_unlock(&g_reg);
	return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL mygs_DestroySwapchainKHR(VkDevice device, VkSwapchainKHR sc,
                                                           const VkAllocationCallbacks* alloc) {
	Dev* d = dev_for(device);
	if (!d) return;
	Swap* s = NULL;
	pthread_mutex_lock(&g_reg);
	for (Swap** pp = &g_swaps; *pp; pp = &(*pp)->next)
		if ((*pp)->h == sc && (*pp)->device == d) {
			s   = *pp;
			*pp = s->next;
			break;
		}
	pthread_mutex_unlock(&g_reg);
	free(s);
	d->DestroySwapchainKHR(device, sc, alloc);
}

static VKAPI_ATTR void VKAPI_CALL mygs_DestroyDevice(VkDevice device, const VkAllocationCallbacks* alloc) {
	Dev* d = dev_for(device);
	if (!d) return;
    pthread_mutex_lock(&g_reg);
    for (Swap** pp = &g_swaps; *pp;) {
        Swap* s = *pp;
        if (s->device == d) {
            *pp = s->next;
            free(s);
        } else {
            pp = &s->next;
        }
    }
	for (Dev** pp = &g_devs; *pp; pp = &(*pp)->next)
		if (*pp == d) {
			*pp = d->next;
			break;
		}
	pthread_mutex_unlock(&g_reg);
	PFN_vkDestroyDevice next = d->DestroyDevice;
	free(d);
	next(device, alloc);
}

// ----------------------------------------------------- instance / device

static VKAPI_ATTR VkResult VKAPI_CALL mygs_CreateInstance(const VkInstanceCreateInfo* ci, const VkAllocationCallbacks* alloc,
                                                          VkInstance* out) {
	VkLayerInstanceCreateInfo* link = (VkLayerInstanceCreateInfo*)ci->pNext;
	while (link && !(link->sType == VK_STRUCTURE_TYPE_LOADER_INSTANCE_CREATE_INFO && link->function == VK_LAYER_LINK_INFO))
		link = (VkLayerInstanceCreateInfo*)link->pNext;
	if (!link) return VK_ERROR_INITIALIZATION_FAILED;
	PFN_vkGetInstanceProcAddr gipa = link->u.pLayerInfo->pfnNextGetInstanceProcAddr;
	link->u.pLayerInfo             = link->u.pLayerInfo->pNext;
	PFN_vkCreateInstance create    = (PFN_vkCreateInstance)gipa(NULL, "vkCreateInstance");
	if (!create) return VK_ERROR_INITIALIZATION_FAILED;

	pthread_once(&report_once, init_report);
	VkResult r = create(ci, alloc, out);
	if (r != VK_SUCCESS) return r;

	Inst* in = calloc(1, sizeof *in);
	if (!in) return r;
	in->key              = key_of(*out);
	in->h                = *out;
	in->gipa             = gipa;
	in->DestroyInstance  = (PFN_vkDestroyInstance)gipa(*out, "vkDestroyInstance");
	pthread_mutex_lock(&g_reg);
	in->next = g_insts;
	g_insts  = in;
	pthread_mutex_unlock(&g_reg);
	return VK_SUCCESS;
}

static VKAPI_ATTR void VKAPI_CALL mygs_DestroyInstance(VkInstance instance, const VkAllocationCallbacks* alloc) {
	Inst* in = inst_for(instance);
	if (!in) return;
	pthread_mutex_lock(&g_reg);
	for (Inst** pp = &g_insts; *pp; pp = &(*pp)->next)
		if (*pp == in) {
			*pp = in->next;
			break;
		}
	pthread_mutex_unlock(&g_reg);
	PFN_vkDestroyInstance next = in->DestroyInstance;
	free(in);
	next(instance, alloc);
}

static VKAPI_ATTR VkResult VKAPI_CALL mygs_CreateDevice(VkPhysicalDevice pd, const VkDeviceCreateInfo* ci,
                                                        const VkAllocationCallbacks* alloc, VkDevice* out) {
	Inst* in = inst_for(pd);
	if (!in) return VK_ERROR_INITIALIZATION_FAILED;
	VkLayerDeviceCreateInfo* link = (VkLayerDeviceCreateInfo*)ci->pNext;
	while (link && !(link->sType == VK_STRUCTURE_TYPE_LOADER_DEVICE_CREATE_INFO && link->function == VK_LAYER_LINK_INFO))
		link = (VkLayerDeviceCreateInfo*)link->pNext;
	if (!link) return VK_ERROR_INITIALIZATION_FAILED;
	PFN_vkGetInstanceProcAddr gipa = link->u.pLayerInfo->pfnNextGetInstanceProcAddr;
	PFN_vkGetDeviceProcAddr   gdpa = link->u.pLayerInfo->pfnNextGetDeviceProcAddr;
	link->u.pLayerInfo             = link->u.pLayerInfo->pNext;
	PFN_vkCreateDevice create      = (PFN_vkCreateDevice)gipa(in->h, "vkCreateDevice");
	if (!create) return VK_ERROR_INITIALIZATION_FAILED;

	VkResult r = create(pd, ci, alloc, out);
	if (r != VK_SUCCESS) return r;

	Dev* d = calloc(1, sizeof *d);
	if (!d) return r;
	d->key         = key_of(*out);
    d->gdpa = gdpa;
    d->DestroyDevice = (PFN_vkDestroyDevice)gdpa(*out, "vkDestroyDevice");
    d->QueuePresentKHR = (PFN_vkQueuePresentKHR)gdpa(*out, "vkQueuePresentKHR");
    d->CreateSwapchainKHR = (PFN_vkCreateSwapchainKHR)gdpa(*out, "vkCreateSwapchainKHR");
    d->DestroySwapchainKHR = (PFN_vkDestroySwapchainKHR)gdpa(*out, "vkDestroySwapchainKHR");
	pthread_mutex_lock(&g_reg);
	d->next = g_devs;
	g_devs  = d;
	pthread_mutex_unlock(&g_reg);
	return VK_SUCCESS;
}

// ------------------------------------------------------------- dispatch

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL mygs_GetDeviceProcAddrImpl(VkDevice device, const char* name);

#define HOOK(fn)                                       \
	if (strcmp(name, "vk" #fn) == 0) return (PFN_vkVoidFunction)mygs_##fn

static PFN_vkVoidFunction device_hook(const char* name) {
	HOOK(QueuePresentKHR);
	HOOK(CreateSwapchainKHR);
	HOOK(DestroySwapchainKHR);
	HOOK(DestroyDevice);
	return NULL;
}

static VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL mygs_GetDeviceProcAddrImpl(VkDevice device, const char* name) {
	if (!device || !name) return NULL;
	Dev* d = dev_for(device);
	if (!d) return NULL;
	if (strcmp(name, "vkGetDeviceProcAddr") == 0) return (PFN_vkVoidFunction)mygs_GetDeviceProcAddrImpl;
	PFN_vkVoidFunction h = device_hook(name);
	if (h) {
		// Swapchain hooks exist only if the next layer has them.
		return d->gdpa(device, name) ? h : NULL;
	}
	return d->gdpa(device, name);
}

EXPORT VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL mygs_vkGetDeviceProcAddr(VkDevice device, const char* name) {
	return mygs_GetDeviceProcAddrImpl(device, name);
}

EXPORT VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL mygs_vkGetInstanceProcAddr(VkInstance instance, const char* name) {
	if (!name) return NULL;
	if (strcmp(name, "vkGetInstanceProcAddr") == 0) return (PFN_vkVoidFunction)mygs_vkGetInstanceProcAddr;
	if (strcmp(name, "vkCreateInstance") == 0) return (PFN_vkVoidFunction)mygs_CreateInstance;
	if (!instance) return NULL;
	Inst* in = inst_for(instance);
	if (!in) return NULL;
	if (strcmp(name, "vkDestroyInstance") == 0) return (PFN_vkVoidFunction)mygs_DestroyInstance;
	if (strcmp(name, "vkCreateDevice") == 0) return (PFN_vkVoidFunction)mygs_CreateDevice;
	if (strcmp(name, "vkGetDeviceProcAddr") == 0) return (PFN_vkVoidFunction)mygs_vkGetDeviceProcAddr;
	PFN_vkVoidFunction h = device_hook(name);
	if (h) return in->gipa(instance, name) ? h : NULL;
	return in->gipa(instance, name);
}

EXPORT VKAPI_ATTR VkResult VKAPI_CALL vkNegotiateLoaderLayerInterfaceVersion(VkNegotiateLayerInterface* v) {
	if (!v || v->sType != LAYER_NEGOTIATE_INTERFACE_STRUCT) return VK_ERROR_INITIALIZATION_FAILED;
	if (v->loaderLayerInterfaceVersion >= 2) {
		v->pfnGetInstanceProcAddr       = mygs_vkGetInstanceProcAddr;
		v->pfnGetDeviceProcAddr         = mygs_vkGetDeviceProcAddr;
		v->pfnGetPhysicalDeviceProcAddr = NULL;
	}
	if (v->loaderLayerInterfaceVersion > 2) v->loaderLayerInterfaceVersion = 2;
	return VK_SUCCESS;
}
