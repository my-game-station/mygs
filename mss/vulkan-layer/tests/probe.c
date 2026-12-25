// Vulkan 1.1 test application for the MyGS capture layer. Renders solid frames into an
// X11 (xcb) window swapchain; frame n has stored byte values B = n, G = 3n, R = 7n
// (mod 256) whatever the format. Optionally resizes the window and recreates the
// swapchain part way through. Run it inside a private gamescope.
//
//   probe FRAMES RESIZE_AT NEW_WIDTH NEW_HEIGHT FORMAT(bgra|rgba|bgra_srgb) FRAME_US
//
// FORMAT white, red and srgb_white present one fixed sRGB colour (BGRA8, the last one
// in an _SRGB format); scrgb_white presents 1.0 in scRGB (float16, linear).
//
// Exit 77 when the requested format is unavailable.
#define _GNU_SOURCE
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <xcb/xcb.h>
#define VK_USE_PLATFORM_XCB_KHR
#include <vulkan/vulkan_core.h>
#include <vulkan/vulkan_xcb.h>

#define CHECK(x)                                                                   \
	do {                                                                           \
		VkResult r_ = (x);                                                         \
		if (r_ != VK_SUCCESS) {                                                    \
			fprintf(stderr, "probe: %s failed: %d (line %d)\n", #x, r_, __LINE__); \
			exit(1);                                                               \
		}                                                                          \
	} while (0)

static VkDevice device;
static VkSwapchainKHR make_swapchain(VkPhysicalDevice pd, VkSurfaceKHR surface, VkFormat want, VkSwapchainKHR old,
                                     VkFormat* format, VkExtent2D* extent) {
	VkSurfaceCapabilitiesKHR caps;
	CHECK(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(pd, surface, &caps));
	uint32_t n = 0;
	vkGetPhysicalDeviceSurfaceFormatsKHR(pd, surface, &n, NULL);
	VkSurfaceFormatKHR* formats = calloc(n, sizeof *formats);
	vkGetPhysicalDeviceSurfaceFormatsKHR(pd, surface, &n, formats);
	// An HDR surface also offers the eight-bit formats in other colour spaces.
	VkColorSpaceKHR space = want == VK_FORMAT_A2B10G10R10_UNORM_PACK32 ? VK_COLOR_SPACE_HDR10_ST2084_EXT
	                        : want == VK_FORMAT_R16G16B16A16_SFLOAT    ? VK_COLOR_SPACE_EXTENDED_SRGB_LINEAR_EXT
	                                                                   : VK_COLOR_SPACE_SRGB_NONLINEAR_KHR;
	int found = -1;
	for (uint32_t i = 0; i < n; i++)
		if (formats[i].format == want && formats[i].colorSpace == space) found = (int)i;
	if (found < 0) {
		fprintf(stderr, "probe: format %d unavailable\n", want);
		exit(77);
	}
	*extent = caps.currentExtent;
	VkSwapchainCreateInfoKHR ci = {.sType            = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR,
	                               .surface          = surface,
	                               .minImageCount    = caps.minImageCount < 3 ? 3 : caps.minImageCount,
	                               .imageFormat      = formats[found].format,
	                               .imageColorSpace  = formats[found].colorSpace,
	                               .imageExtent      = *extent,
	                               .imageArrayLayers = 1,
	                               .imageUsage       = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
	                               .imageSharingMode = VK_SHARING_MODE_EXCLUSIVE,
	                               .preTransform     = caps.currentTransform,
	                               .compositeAlpha   = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR,
	                               .presentMode      = VK_PRESENT_MODE_FIFO_KHR,
	                               .clipped          = VK_TRUE,
	                               .oldSwapchain     = old};
	if (ci.minImageCount > caps.maxImageCount && caps.maxImageCount) ci.minImageCount = caps.maxImageCount;
	VkSwapchainKHR sc;
	CHECK(vkCreateSwapchainKHR(device, &ci, NULL, &sc));
	*format = ci.imageFormat;
	free(formats);
	fprintf(stderr, "probe: swapchain %ux%u format %d\n", extent->width, extent->height, *format);
	return sc;
}

static float srgb_to_linear(float c) { return c <= 0.04045f ? c / 12.92f : powf((c + 0.055f) / 1.055f, 2.4f); }

// A stationary PQ staircase for source-to-receiver checks. The values are
// full-range ten-bit ST 2084 codes for 0 through 1000 cd/m².
static VkBuffer reference_bars(VkPhysicalDevice pd, VkExtent2D size,
                               VkDeviceMemory *memory, int moving) {
  static const unsigned pq[] = {0,   6,   15,  22,  47,  64,  120, 153, 254,
                                307, 450, 520, 594, 668, 712, 757, 769};
  VkBufferCreateInfo info = {.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
                             .size = (VkDeviceSize)size.width * size.height * 4,
                             .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT,
                             .sharingMode = VK_SHARING_MODE_EXCLUSIVE};
  VkBuffer buffer;
  CHECK(vkCreateBuffer(device, &info, NULL, &buffer));
  VkMemoryRequirements req;
  vkGetBufferMemoryRequirements(device, buffer, &req);
  VkPhysicalDeviceMemoryProperties props;
  vkGetPhysicalDeviceMemoryProperties(pd, &props);
  unsigned type = 0;
  VkMemoryPropertyFlags flags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
  while (type < props.memoryTypeCount &&
         (!(req.memoryTypeBits & (1u << type)) ||
          (props.memoryTypes[type].propertyFlags & flags) != flags))
    ++type;
  if (type == props.memoryTypeCount)
    exit(77);
  VkMemoryAllocateInfo alloc = {.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                                .allocationSize = req.size,
                                .memoryTypeIndex = type};
  CHECK(vkAllocateMemory(device, &alloc, NULL, memory));
  CHECK(vkBindBufferMemory(device, buffer, *memory, 0));
  uint32_t *pixels;
  CHECK(vkMapMemory(device, *memory, 0, info.size, 0, (void **)&pixels));
  for (unsigned x = 0; x < size.width; ++x) {
    unsigned v = pq[x * (sizeof(pq) / sizeof(pq[0])) / size.width];
    pixels[x] = 0xc0000000u | (v << 20) | (v << 10) | v;
  }
  for (unsigned y = 1; y < size.height; ++y)
    memcpy(pixels + y * size.width, pixels, size.width * 4);
  if (moving) {
    // A fixed colored tile field pans beneath the staircase. Upload it once.
    for (unsigned y = size.height / 2; y < size.height; ++y)
      for (unsigned x = 0; x < size.width; ++x) {
        unsigned tile = (x / 48 + 3 * (y / 48)) % 8;
        unsigned base = 96 + (x % 48) * 4 + (y % 48) * 3;
        unsigned red = base + ((tile & 1) ? 150 : 0),
                 green = base + ((tile & 2) ? 150 : 0),
                 blue = base + ((tile & 4) ? 150 : 0);
        pixels[y * size.width + x] =
            0xc0000000u | (blue << 20) | (green << 10) | red;
      }
  }
  vkUnmapMemory(device, *memory);
  return buffer;
}

int main(int argc, char** argv) {
	if (argc < 7) return 2;
	int        frames = atoi(argv[1]), resize_at = atoi(argv[2]);
	uint32_t   nw = (uint32_t)atoi(argv[3]), nh = (uint32_t)atoi(argv[4]);
	const int moving = strcmp(argv[5], "hdr-pan") == 0;
	const int bars = moving || strcmp(argv[5], "hdr-bars") == 0;
	const int  fixed = strstr(argv[5], "white") ? 2 : strcmp(argv[5], "red") == 0;
	const int  extended = strcmp(argv[5], "scrgb_white") == 0;
	VkFormat   want = (bars || strcmp(argv[5], "hdr10") == 0) ? VK_FORMAT_A2B10G10R10_UNORM_PACK32 : strcmp(argv[5], "rgba") == 0 ? VK_FORMAT_R8G8B8A8_UNORM
	                  : extended ? VK_FORMAT_R16G16B16A16_SFLOAT
	                  : strcmp(argv[5], "bgra_srgb") == 0 || strcmp(argv[5], "srgb_white") == 0 ? VK_FORMAT_B8G8R8A8_SRGB
	                                                       : VK_FORMAT_B8G8R8A8_UNORM;
	useconds_t frame_us = (useconds_t)atoi(argv[6]);

	int                 screen_no;
	xcb_connection_t*   xc = xcb_connect(NULL, &screen_no);
	if (xcb_connection_has_error(xc)) return 3;
	const xcb_setup_t*  setup  = xcb_get_setup(xc);
	xcb_screen_iterator_t it   = xcb_setup_roots_iterator(setup);
	xcb_screen_t*       scr    = it.data;
	xcb_window_t        window = xcb_generate_id(xc);
	xcb_create_window(xc, XCB_COPY_FROM_PARENT, window, scr->root, 0, 0, bars ? nw : 640, bars ? nh : 360, 0, XCB_WINDOW_CLASS_INPUT_OUTPUT,
	                  scr->root_visual, 0, NULL);
	xcb_map_window(xc, window);
	xcb_flush(xc);
	usleep(300000);

	const char*          iext[] = {"VK_KHR_surface", "VK_KHR_xcb_surface", "VK_EXT_swapchain_colorspace"};
	VkApplicationInfo    app    = {.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_1};
	VkInstanceCreateInfo ici    = {.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app,
	                               .enabledExtensionCount = want == VK_FORMAT_A2B10G10R10_UNORM_PACK32 || extended ? 3 : 2, .ppEnabledExtensionNames = iext};
	VkInstance inst;
	CHECK(vkCreateInstance(&ici, NULL, &inst));
	VkXcbSurfaceCreateInfoKHR xsi = {.sType = VK_STRUCTURE_TYPE_XCB_SURFACE_CREATE_INFO_KHR, .connection = xc, .window = window};
	VkSurfaceKHR surface;
	CHECK(vkCreateXcbSurfaceKHR(inst, &xsi, NULL, &surface));
	uint32_t pn = 0;
	vkEnumeratePhysicalDevices(inst, &pn, NULL);
	VkPhysicalDevice* pds = calloc(pn, sizeof *pds);
	vkEnumeratePhysicalDevices(inst, &pn, pds);
	VkPhysicalDevice pd = pds[0];
	for (uint32_t i = 0; i < pn; i++) {  // the NVIDIA device when present: the host encodes there
		VkPhysicalDeviceProperties props;
		vkGetPhysicalDeviceProperties(pds[i], &props);
		if (props.vendorID == 0x10de) pd = pds[i];
	}
	uint32_t qn = 0;
	vkGetPhysicalDeviceQueueFamilyProperties(pd, &qn, NULL);
	VkQueueFamilyProperties* qp = calloc(qn, sizeof *qp);
	vkGetPhysicalDeviceQueueFamilyProperties(pd, &qn, qp);
	uint32_t family = UINT32_MAX;
	for (uint32_t i = 0; i < qn; i++) {
		VkBool32 present = VK_FALSE;
		vkGetPhysicalDeviceSurfaceSupportKHR(pd, i, surface, &present);
		if ((qp[i].queueFlags & VK_QUEUE_GRAPHICS_BIT) && present) {
			family = i;
			break;
		}
	}
	if (family == UINT32_MAX) {
		fprintf(stderr, "probe: no present queue\n");
		return 77;
	}
	float                    prio = 1;
	VkDeviceQueueCreateInfo  dq   = {.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = family,
	                                 .queueCount = 1, .pQueuePriorities = &prio};
	const char*              dext[] = {"VK_KHR_swapchain"};
	VkDeviceCreateInfo       dci    = {.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .queueCreateInfoCount = 1,
	                                   .pQueueCreateInfos = &dq, .enabledExtensionCount = 1, .ppEnabledExtensionNames = dext};
	CHECK(vkCreateDevice(pd, &dci, NULL, &device));
	VkQueue queue;
	vkGetDeviceQueue(device, family, 0, &queue);

	VkFormat       fmt;
	VkExtent2D     extent;
	VkSwapchainKHR sc = make_swapchain(pd, surface, want, VK_NULL_HANDLE, &fmt, &extent);
	VkDeviceMemory bars_memory = VK_NULL_HANDLE;
	VkBuffer bars_buffer = bars ? reference_bars(pd, extent, &bars_memory, moving) : VK_NULL_HANDLE;
	VkCommandPool  pool;
	VkCommandPoolCreateInfo pci = {.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
	                               .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = family};
	CHECK(vkCreateCommandPool(device, &pci, NULL, &pool));
	VkCommandBuffer             cb;
	VkCommandBufferAllocateInfo cai = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
	                                   .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1};
	CHECK(vkAllocateCommandBuffers(device, &cai, &cb));
	VkSemaphoreCreateInfo sci = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
	VkSemaphore           acquire, render;
	CHECK(vkCreateSemaphore(device, &sci, NULL, &acquire));
	CHECK(vkCreateSemaphore(device, &sci, NULL, &render));

	for (int n = 0; n < frames; n++) {
		if (!bars && n == resize_at && nw) {
			uint32_t v[2] = {nw, nh};
			xcb_configure_window(xc, window, XCB_CONFIG_WINDOW_WIDTH | XCB_CONFIG_WINDOW_HEIGHT, v);
			xcb_flush(xc);
			usleep(300000);
			vkDeviceWaitIdle(device);
			VkSwapchainKHR next = make_swapchain(pd, surface, want, sc, &fmt, &extent);
			vkDestroySwapchainKHR(device, sc, NULL);
			sc = next;
		}
		uint32_t idx;
		VkResult ar = vkAcquireNextImageKHR(device, sc, UINT64_MAX, acquire, VK_NULL_HANDLE, &idx);
		if (ar != VK_SUCCESS && ar != VK_SUBOPTIMAL_KHR) {
			fprintf(stderr, "probe: acquire failed: %d\n", ar);
			return 1;
		}
		uint32_t imgs = 0;
		vkGetSwapchainImagesKHR(device, sc, &imgs, NULL);
		VkImage* images = calloc(imgs, sizeof *images);
		vkGetSwapchainImagesKHR(device, sc, &imgs, images);
		float c[3] = {(float)((n * 7) & 255) / 255.f, (float)((n * 3) & 255) / 255.f, (float)(n & 255) / 255.f};
		if (fmt == VK_FORMAT_A2B10G10R10_UNORM_PACK32) {
			c[0] = (float)((7 * n + 301) & 1023) / 1023.f;
			c[1] = (float)((3 * n + 5) & 1023) / 1023.f;
			c[2] = (float)(n & 1023) / 1023.f;
		}
		if (fixed) c[0] = 1.f, c[1] = c[2] = fixed == 2 ? 1.f : 0.f;
		if (fmt == VK_FORMAT_B8G8R8A8_SRGB)
			for (int k = 0; k < 3; k++) c[k] = srgb_to_linear(c[k]);
		VkClearColorValue color = {.float32 = {c[0], c[1], c[2], 1.f}};
		vkResetCommandBuffer(cb, 0);
		VkCommandBufferBeginInfo bi = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
		                               .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT};
		CHECK(vkBeginCommandBuffer(cb, &bi));
		VkImageSubresourceRange all = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
		VkImageMemoryBarrier    b   = {.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
		                               .oldLayout = VK_IMAGE_LAYOUT_UNDEFINED, .newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
		                               .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
		                               .image = images[idx], .subresourceRange = all};
		vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &b);
    if (bars) {
      unsigned offset = moving ? (n * 8u) % extent.width : 0;
      VkBufferImageCopy regions[2] = {
          {.bufferOffset = (VkDeviceSize)offset * 4,
           .bufferRowLength = extent.width,
           .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
           .imageExtent = {extent.width - offset, extent.height, 1}}};
      if (offset) {
        regions[1] = regions[0];
        regions[1].bufferOffset = 0;
        regions[1].imageOffset.x = extent.width - offset;
        regions[1].imageExtent.width = offset;
      }
      vkCmdCopyBufferToImage(cb, bars_buffer, images[idx],
                             VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                             offset ? 2 : 1, regions);
    } else
      vkCmdClearColorImage(cb, images[idx],
                           VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &color, 1,
                           &all);
		b.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
		b.dstAccessMask = 0;
		b.oldLayout     = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
		b.newLayout     = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR;
		vkCmdPipelineBarrier(cb, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, 0, 0, NULL, 0, NULL, 1, &b);
		CHECK(vkEndCommandBuffer(cb));
		VkPipelineStageFlags stage = VK_PIPELINE_STAGE_TRANSFER_BIT;
		VkSubmitInfo si = {.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .waitSemaphoreCount = 1, .pWaitSemaphores = &acquire,
		                   .pWaitDstStageMask = &stage, .commandBufferCount = 1, .pCommandBuffers = &cb,
		                   .signalSemaphoreCount = 1, .pSignalSemaphores = &render};
		CHECK(vkQueueSubmit(queue, 1, &si, VK_NULL_HANDLE));
		VkPresentInfoKHR pi = {.sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, .waitSemaphoreCount = 1, .pWaitSemaphores = &render,
		                       .swapchainCount = 1, .pSwapchains = &sc, .pImageIndices = &idx};
		VkResult pr = vkQueuePresentKHR(queue, &pi);
		if (pr != VK_SUCCESS && pr != VK_SUBOPTIMAL_KHR) {
			fprintf(stderr, "probe: present failed: %d\n", pr);
			return 1;
		}
		vkQueueWaitIdle(queue);
		free(images);
		if (frame_us) usleep(frame_us);
	}
	vkDeviceWaitIdle(device);
	vkDestroySwapchainKHR(device, sc, NULL);
	if (bars) {
		vkDestroyBuffer(device, bars_buffer, NULL);
		vkFreeMemory(device, bars_memory, NULL);
	}
	vkDestroyDevice(device, NULL);
	fprintf(stderr, "probe: done %d frames\n", frames);
	return 0;
}
