// Gamescope GPU capture, Vulkan side. Gamescope hands its PipeWire frames out as
// LINEAR dma-bufs, which NVIDIA's EGL refuses to import, so GStreamer GL cannot
// carry them to CUDA. NVIDIA Vulkan can import them: each dma-buf becomes a
// VkBuffer (dedicated import) and a GPU copy moves the frame into one exportable
// staging buffer that CUDA maps (opaque fd). No frame byte touches the CPU.
// libvulkan is loaded at runtime so hosts without it still start.
#include <dlfcn.h>
#include <linux/dma-buf.h>
#include <poll.h>
#include <sys/ioctl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan_core.h>

#define CACHE 8

struct imported {
	dev_t           device;
	ino_t           inode;
	uint64_t        size;
	VkBuffer        buffer;
	VkDeviceMemory  memory;
	uint64_t        used;
};

struct mygs_gpu {
	void*            library;
	VkInstance       instance;
	VkPhysicalDevice physical;
	VkDevice         device;
	VkQueue          queue;
	VkCommandPool    pool;
	VkCommandBuffer  commands;
	VkFence          fence;
	uint32_t         family;
	VkBuffer         staging;
	VkDeviceMemory   staging_memory;
	uint64_t         staging_size;
	struct imported  cache[CACHE];
	uint64_t         clock;
	PFN_vkGetInstanceProcAddr          GetInstanceProcAddr;
	PFN_vkDestroyInstance              DestroyInstance;
	PFN_vkDestroyDevice                DestroyDevice;
	PFN_vkGetDeviceQueue               GetDeviceQueue;
	PFN_vkCreateCommandPool            CreateCommandPool;
	PFN_vkDestroyCommandPool           DestroyCommandPool;
	PFN_vkAllocateCommandBuffers       AllocateCommandBuffers;
	PFN_vkCreateFence                  CreateFence;
	PFN_vkDestroyFence                 DestroyFence;
	PFN_vkWaitForFences                WaitForFences;
	PFN_vkResetFences                  ResetFences;
	PFN_vkCreateBuffer                 CreateBuffer;
	PFN_vkDestroyBuffer                DestroyBuffer;
	PFN_vkGetBufferMemoryRequirements  GetBufferMemoryRequirements;
	PFN_vkAllocateMemory               AllocateMemory;
	PFN_vkFreeMemory                   FreeMemory;
	PFN_vkBindBufferMemory             BindBufferMemory;
	PFN_vkBeginCommandBuffer           BeginCommandBuffer;
	PFN_vkEndCommandBuffer             EndCommandBuffer;
	PFN_vkResetCommandBuffer           ResetCommandBuffer;
	PFN_vkCmdCopyBuffer                CmdCopyBuffer;
	PFN_vkCmdPipelineBarrier           CmdPipelineBarrier;
	PFN_vkQueueSubmit                  QueueSubmit;
	PFN_vkGetMemoryFdKHR               GetMemoryFd;
	PFN_vkGetMemoryFdPropertiesKHR     GetMemoryFdProperties;
	PFN_vkGetPhysicalDeviceMemoryProperties GetPhysicalDeviceMemoryProperties;
};

static void fail(char* err, size_t len, const char* what, VkResult r) {
	snprintf(err, len, "%s failed (VkResult %d)", what, (int)r);
}

static uint32_t memory_type(struct mygs_gpu* g, uint32_t bits, VkMemoryPropertyFlags want) {
	VkPhysicalDeviceMemoryProperties p;
	g->GetPhysicalDeviceMemoryProperties(g->physical, &p);
	for (uint32_t i = 0; i < p.memoryTypeCount; i++)
		if ((bits & (1u << i)) && (p.memoryTypes[i].propertyFlags & want) == want) return i;
	return UINT32_MAX;
}

static void drop_import(struct mygs_gpu* g, struct imported* e) {
	if (e->buffer) g->DestroyBuffer(g->device, e->buffer, NULL);
	if (e->memory) g->FreeMemory(g->device, e->memory, NULL);
	memset(e, 0, sizeof(*e));
}

void mygs_gpu_close(struct mygs_gpu* g) {
	if (g == NULL) return;
	if (g->device) {
		for (int i = 0; i < CACHE; i++) drop_import(g, &g->cache[i]);
		if (g->staging) g->DestroyBuffer(g->device, g->staging, NULL);
		if (g->staging_memory) g->FreeMemory(g->device, g->staging_memory, NULL);
		if (g->fence) g->DestroyFence(g->device, g->fence, NULL);
		if (g->pool) g->DestroyCommandPool(g->device, g->pool, NULL);
		g->DestroyDevice(g->device, NULL);
	}
	if (g->instance) g->DestroyInstance(g->instance, NULL);
	if (g->library) dlclose(g->library);
	free(g);
}

// Open the Vulkan device whose deviceUUID equals the encoder's CUDA device UUID.
struct mygs_gpu* mygs_gpu_open(const unsigned char uuid[16], char* err, size_t len) {
	struct mygs_gpu* g = calloc(1, sizeof(*g));
	if (g == NULL) {
		snprintf(err, len, "out of memory");
		return NULL;
	}
	g->library = dlopen("libvulkan.so.1", RTLD_NOW | RTLD_LOCAL);
	if (g->library == NULL) {
		snprintf(err, len, "the Vulkan loader (libvulkan.so.1) is unavailable");
		free(g);
		return NULL;
	}
	g->GetInstanceProcAddr = (PFN_vkGetInstanceProcAddr)dlsym(g->library, "vkGetInstanceProcAddr");
	PFN_vkCreateInstance CreateInstance =
	    g->GetInstanceProcAddr ? (PFN_vkCreateInstance)g->GetInstanceProcAddr(NULL, "vkCreateInstance") : NULL;
	if (CreateInstance == NULL) {
		snprintf(err, len, "the Vulkan loader lacks vkCreateInstance");
		mygs_gpu_close(g);
		return NULL;
	}
	VkApplicationInfo    app  = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "mss-capture", .apiVersion = VK_API_VERSION_1_1};
	VkInstanceCreateInfo info = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app};
	VkResult r = CreateInstance(&info, NULL, &g->instance);
	if (r != VK_SUCCESS) {
		fail(err, len, "vkCreateInstance", r);
		mygs_gpu_close(g);
		return NULL;
	}
#define I(name) ((PFN_vk##name)g->GetInstanceProcAddr(g->instance, "vk" #name))
	g->DestroyInstance                   = I(DestroyInstance);
	g->GetPhysicalDeviceMemoryProperties = I(GetPhysicalDeviceMemoryProperties);
	PFN_vkEnumeratePhysicalDevices      Enumerate  = I(EnumeratePhysicalDevices);
	PFN_vkGetPhysicalDeviceProperties2  Properties = I(GetPhysicalDeviceProperties2);
	PFN_vkCreateDevice                  CreateDevice = I(CreateDevice);
	PFN_vkGetDeviceProcAddr             DeviceProc = I(GetDeviceProcAddr);
	PFN_vkGetPhysicalDeviceQueueFamilyProperties Families = I(GetPhysicalDeviceQueueFamilyProperties);
#undef I
	uint32_t         count = 16;
	VkPhysicalDevice devices[16];
	r = Enumerate ? Enumerate(g->instance, &count, devices) : VK_ERROR_INITIALIZATION_FAILED;
	if (r != VK_SUCCESS && r != VK_INCOMPLETE) {
		fail(err, len, "vkEnumeratePhysicalDevices", r);
		mygs_gpu_close(g);
		return NULL;
	}
	for (uint32_t i = 0; i < count && g->physical == NULL; i++) {
		VkPhysicalDeviceIDProperties id    = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES};
		VkPhysicalDeviceProperties2  props = {.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &id};
		Properties(devices[i], &props);
		if (memcmp(id.deviceUUID, uuid, 16) == 0) g->physical = devices[i];
	}
	if (g->physical == NULL) {
		snprintf(err, len, "Vulkan cannot see the encoder's GPU");
		mygs_gpu_close(g);
		return NULL;
	}
	uint32_t                families = 16, family = UINT32_MAX;
	VkQueueFamilyProperties queues[16];
	Families(g->physical, &families, queues);
	for (uint32_t i = 0; i < families && family == UINT32_MAX; i++)
		if (queues[i].queueFlags & (VK_QUEUE_TRANSFER_BIT | VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT)) family = i;
	const char* extensions[] = {"VK_KHR_external_memory_fd", "VK_EXT_external_memory_dma_buf"};
	float                   priority = 1.0f;
	VkDeviceQueueCreateInfo queue    = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = family, .queueCount = 1, .pQueuePriorities = &priority};
	VkDeviceCreateInfo      device   = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .queueCreateInfoCount = 1, .pQueueCreateInfos = &queue, .enabledExtensionCount = 2, .ppEnabledExtensionNames = extensions};
	r = CreateDevice(g->physical, &device, NULL, &g->device);
	if (r != VK_SUCCESS) {
		fail(err, len, "vkCreateDevice (dma-buf import extensions)", r);
		mygs_gpu_close(g);
		return NULL;
	}
#define D(name) (g->name = (PFN_vk##name)DeviceProc(g->device, "vk" #name))
	D(DestroyDevice); D(GetDeviceQueue); D(CreateCommandPool); D(DestroyCommandPool);
	D(AllocateCommandBuffers); D(CreateFence); D(DestroyFence); D(WaitForFences); D(ResetFences);
	D(CreateBuffer); D(DestroyBuffer); D(GetBufferMemoryRequirements); D(AllocateMemory); D(FreeMemory);
	D(BindBufferMemory); D(BeginCommandBuffer); D(EndCommandBuffer); D(ResetCommandBuffer);
	D(CmdCopyBuffer); D(CmdPipelineBarrier); D(QueueSubmit);
#undef D
	g->GetMemoryFd           = (PFN_vkGetMemoryFdKHR)DeviceProc(g->device, "vkGetMemoryFdKHR");
	g->GetMemoryFdProperties = (PFN_vkGetMemoryFdPropertiesKHR)DeviceProc(g->device, "vkGetMemoryFdPropertiesKHR");
	g->GetDeviceQueue(g->device, family, 0, &g->queue);
	g->family = family;
	VkCommandPoolCreateInfo     pool  = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = family};
	VkFenceCreateInfo           fence = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
	r = g->CreateCommandPool(g->device, &pool, NULL, &g->pool);
	if (r == VK_SUCCESS) {
		VkCommandBufferAllocateInfo alloc = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = g->pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
		r = g->AllocateCommandBuffers(g->device, &alloc, &g->commands);
	}
	if (r == VK_SUCCESS) r = g->CreateFence(g->device, &fence, NULL, &g->fence);
	if (r != VK_SUCCESS) {
		fail(err, len, "Vulkan command setup", r);
		mygs_gpu_close(g);
		return NULL;
	}
	return g;
}

// (Re)create the exportable staging buffer. Returns its opaque fd for CUDA (the
// caller owns it) or -1 with err set.
int mygs_gpu_staging(struct mygs_gpu* g, uint64_t size, char* err, size_t len) {
	if (g->staging) g->DestroyBuffer(g->device, g->staging, NULL);
	if (g->staging_memory) g->FreeMemory(g->device, g->staging_memory, NULL);
	g->staging = VK_NULL_HANDLE;
	g->staging_memory = VK_NULL_HANDLE;
	g->staging_size = 0;
	VkExternalMemoryBufferCreateInfo external = {.sType = VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO, .handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT};
	VkBufferCreateInfo buffer = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .pNext = &external, .size = size, .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT};
	VkResult r = g->CreateBuffer(g->device, &buffer, NULL, &g->staging);
	if (r != VK_SUCCESS) {
		fail(err, len, "staging vkCreateBuffer", r);
		return -1;
	}
	VkMemoryRequirements req;
	g->GetBufferMemoryRequirements(g->device, g->staging, &req);
	VkMemoryDedicatedAllocateInfo dedicated = {.sType = VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, .buffer = g->staging};
	VkExportMemoryAllocateInfo    exported  = {.sType = VK_STRUCTURE_TYPE_EXPORT_MEMORY_ALLOCATE_INFO, .pNext = &dedicated, .handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT};
	VkMemoryAllocateInfo alloc = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .pNext = &exported, .allocationSize = req.size,
	                              .memoryTypeIndex = memory_type(g, req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)};
	r = g->AllocateMemory(g->device, &alloc, NULL, &g->staging_memory);
	if (r == VK_SUCCESS) r = g->BindBufferMemory(g->device, g->staging, g->staging_memory, 0);
	int fd = -1;
	VkMemoryGetFdInfoKHR get = {.sType = VK_STRUCTURE_TYPE_MEMORY_GET_FD_INFO_KHR, .memory = g->staging_memory, .handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT};
	if (r == VK_SUCCESS) r = g->GetMemoryFd(g->device, &get, &fd);
	if (r != VK_SUCCESS) {
		fail(err, len, "staging export", r);
		return -1;
	}
	g->staging_size = req.size;
	return fd;
}

static struct imported* import(struct mygs_gpu* g, int fd, uint64_t size, char* err, size_t len) {
	struct stat st;
	if (fstat(fd, &st) != 0) {
		snprintf(err, len, "dma-buf fstat failed");
		return NULL;
	}
	struct imported* free_slot = NULL;
	struct imported* oldest    = &g->cache[0];
	for (int i = 0; i < CACHE; i++) {
		struct imported* e = &g->cache[i];
		if (e->buffer && e->device == st.st_dev && e->inode == st.st_ino && e->size == size) {
			e->used = ++g->clock;
			return e;
		}
		if (!e->buffer && free_slot == NULL) free_slot = e;
		if (e->used < oldest->used) oldest = e;
	}
	struct imported* e = free_slot ? free_slot : oldest;
	drop_import(g, e);
	VkMemoryFdPropertiesKHR props = {.sType = VK_STRUCTURE_TYPE_MEMORY_FD_PROPERTIES_KHR};
	VkResult r = g->GetMemoryFdProperties(g->device, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT, fd, &props);
	if (r != VK_SUCCESS) {
		fail(err, len, "dma-buf vkGetMemoryFdPropertiesKHR", r);
		return NULL;
	}
	VkExternalMemoryBufferCreateInfo external = {.sType = VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO, .handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT};
	VkBufferCreateInfo buffer = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .pNext = &external, .size = size, .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT};
	r = g->CreateBuffer(g->device, &buffer, NULL, &e->buffer);
	if (r != VK_SUCCESS) {
		fail(err, len, "dma-buf vkCreateBuffer", r);
		e->buffer = VK_NULL_HANDLE;
		return NULL;
	}
	VkMemoryRequirements req;
	g->GetBufferMemoryRequirements(g->device, e->buffer, &req);
	int owned = dup(fd); // Vulkan owns the descriptor after a successful import.
	VkMemoryDedicatedAllocateInfo dedicated = {.sType = VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, .buffer = e->buffer};
	VkImportMemoryFdInfoKHR       imported  = {.sType = VK_STRUCTURE_TYPE_IMPORT_MEMORY_FD_INFO_KHR, .pNext = &dedicated, .handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT, .fd = owned};
	VkMemoryAllocateInfo alloc = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .pNext = &imported, .allocationSize = size,
	                              .memoryTypeIndex = memory_type(g, req.memoryTypeBits & props.memoryTypeBits, 0)};
	r = owned < 0 ? VK_ERROR_TOO_MANY_OBJECTS : g->AllocateMemory(g->device, &alloc, NULL, &e->memory);
	if (r != VK_SUCCESS) {
		if (owned >= 0) close(owned);
		e->memory = VK_NULL_HANDLE;
		drop_import(g, e);
		fail(err, len, "dma-buf import (vkAllocateMemory)", r);
		return NULL;
	}
	r = g->BindBufferMemory(g->device, e->buffer, e->memory, 0);
	if (r != VK_SUCCESS) {
		drop_import(g, e);
		fail(err, len, "dma-buf vkBindBufferMemory", r);
		return NULL;
	}
	e->device = st.st_dev;
	e->inode  = st.st_ino;
	e->size   = size;
	e->used   = ++g->clock;
	return e;
}

// Copy `regions` byte ranges of the dma-buf `fd` (total size `size`) into the
// staging buffer and wait for the GPU. src/dst/bytes are per region.
int mygs_gpu_copy(struct mygs_gpu* g, int fd, uint64_t size, unsigned regions, const uint64_t* src,
                 const uint64_t* dst, const uint64_t* bytes, char* err, size_t len) {
	if (regions == 0 || regions > 4) {
		snprintf(err, len, "invalid copy regions");
		return 0;
	}
	VkBufferCopy copy[4];
	for (unsigned i = 0; i < regions; i++) {
		if (src[i] + bytes[i] > size || dst[i] + bytes[i] > g->staging_size) {
			snprintf(err, len, "frame region outside its buffer");
			return 0;
		}
		copy[i].srcOffset = src[i];
		copy[i].dstOffset = dst[i];
		copy[i].size      = bytes[i];
	}
	struct imported* e = import(g, fd, size, err, len);
	if (e == NULL) return 0;
	// The compositor may hand the buffer over before its GPU writes finish: wait for
	// the dma-buf's write fence (implicit sync), bounded so a missing fence cannot stall.
	struct dma_buf_export_sync_file sync = {.flags = DMA_BUF_SYNC_READ, .fd = -1};
	static int reported;
	if (ioctl(fd, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, &sync) == 0 && sync.fd >= 0) {
		struct pollfd ready = {.fd = sync.fd, .events = POLLIN};
		int pending = poll(&ready, 1, 0) == 0;
		if (pending) (void)poll(&ready, 1, 50);
		close(sync.fd);
		if (reported < 3 && pending) { reported++; fprintf(stderr, "MyGS GPU capture: waited for the compositor's write fence\n"); }
	} else if (!reported) {
		reported = 3;
		fprintf(stderr, "MyGS GPU capture: dma-buf has no exportable fence\n");
	}
	VkCommandBufferBeginInfo begin = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
	VkResult r = g->ResetCommandBuffer(g->commands, 0);
	if (r == VK_SUCCESS) r = g->BeginCommandBuffer(g->commands, &begin);
	if (r == VK_SUCCESS) {
		// Acquire the externally written memory before reading it.
		VkBufferMemoryBarrier acquire = {.sType = VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER,
		                                 .srcAccessMask = 0, .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT,
		                                 .srcQueueFamilyIndex = VK_QUEUE_FAMILY_EXTERNAL, .dstQueueFamilyIndex = g->family,
		                                 .buffer = e->buffer, .offset = 0, .size = VK_WHOLE_SIZE};
		g->CmdPipelineBarrier(g->commands, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 1, &acquire, 0, NULL);
		g->CmdCopyBuffer(g->commands, e->buffer, g->staging, regions, copy);
		r = g->EndCommandBuffer(g->commands);
	}
	VkSubmitInfo submit = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &g->commands};
	if (r == VK_SUCCESS) r = g->ResetFences(g->device, 1, &g->fence);
	if (r == VK_SUCCESS) r = g->QueueSubmit(g->queue, 1, &submit, g->fence);
	if (r == VK_SUCCESS) r = g->WaitForFences(g->device, 1, &g->fence, VK_TRUE, 1000000000ull);
	if (r != VK_SUCCESS) {
		fail(err, len, "dma-buf GPU copy", r);
		return 0;
	}
	return 1;
}
