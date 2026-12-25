// CUDA staging for Streamscope DMA-BUF capture.
#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#ifdef MYGS_HAVE_CUDA_H
#include <cuda.h>

static struct {
	int loaded;
	__typeof__(cuInit)*                        Init;
	__typeof__(cuDeviceGet)*                   DeviceGet;
	__typeof__(cuDeviceGetUuid)*               DeviceGetUuid;
	__typeof__(cuCtxPushCurrent)*              CtxPushCurrent;
	__typeof__(cuCtxPopCurrent)*               CtxPopCurrent;
	__typeof__(cuStreamCreate)*                StreamCreate;
	__typeof__(cuStreamDestroy)*               StreamDestroy;
	__typeof__(cuStreamSynchronize)*           StreamSynchronize;
	__typeof__(cuImportExternalMemory)*        ImportExternalMemory;
	__typeof__(cuExternalMemoryGetMappedBuffer)* GetMappedBuffer;
	__typeof__(cuDestroyExternalMemory)*       DestroyExternalMemory;
	__typeof__(cuMemcpy2DAsync)*               Memcpy2DAsync;
	__typeof__(cuMemFree)*                     MemFree;
	__typeof__(cuEventCreate)*                 EventCreate;
	__typeof__(cuEventRecord)*                 EventRecord;
	__typeof__(cuEventSynchronize)*            EventSynchronize;
	__typeof__(cuEventDestroy)*                EventDestroy;
	__typeof__(cuGetErrorString)*              GetErrorString;
} cu;

static void error_text(char* out, size_t len, const char* what, CUresult r) {
	const char* name = NULL;
	if (cu.GetErrorString != NULL) cu.GetErrorString(r, &name);
	snprintf(out, len, "%s failed: %s (%d)", what, name != NULL ? name : "unknown", (int)r);
}

static int load(char* err, size_t len) {
	if (cu.loaded) return 1;
	void* lib = dlopen("libcuda.so.1", RTLD_NOW | RTLD_LOCAL);
	if (lib == NULL) {
		snprintf(err, len, "NVIDIA CUDA driver (libcuda.so.1) unavailable");
		return 0;
	}
#define LOAD(field, name)                                                  \
	if ((*(void**)&cu.field = dlsym(lib, name)) == NULL) {                 \
		snprintf(err, len, "libcuda lacks %s", name);                      \
		return 0;                                                          \
	}
	LOAD(Init, "cuInit");
	LOAD(DeviceGet, "cuDeviceGet");
	LOAD(DeviceGetUuid, "cuDeviceGetUuid_v2");
	LOAD(CtxPushCurrent, "cuCtxPushCurrent_v2");
	LOAD(CtxPopCurrent, "cuCtxPopCurrent_v2");
	LOAD(StreamCreate, "cuStreamCreate");
	LOAD(StreamDestroy, "cuStreamDestroy_v2");
	LOAD(StreamSynchronize, "cuStreamSynchronize");
	LOAD(ImportExternalMemory, "cuImportExternalMemory");
	LOAD(GetMappedBuffer, "cuExternalMemoryGetMappedBuffer");
	LOAD(DestroyExternalMemory, "cuDestroyExternalMemory");
	LOAD(Memcpy2DAsync, "cuMemcpy2DAsync_v2");
	LOAD(MemFree, "cuMemFree_v2");
	LOAD(EventCreate, "cuEventCreate");
	LOAD(EventRecord, "cuEventRecord");
	LOAD(EventSynchronize, "cuEventSynchronize");
	LOAD(EventDestroy, "cuEventDestroy_v2");
	LOAD(GetErrorString, "cuGetErrorString");
#undef LOAD
	CUresult r = cu.Init(0);
	if (r != CUDA_SUCCESS) {
		error_text(err, len, "cuInit", r);
		return 0;
	}
	cu.loaded = 1;
	return 1;
}

// Gamescope GPU capture: one exported Vulkan staging buffer (opaque fd) that CUDA
// copies encoder frames from.
struct mygs_cuda_staging {
	CUcontext        context;
	CUstream         stream;
	CUexternalMemory memory;
	CUdeviceptr      mapped;
	CUevent          done;
	uint64_t         size;
};

// UUID of CUDA device `ordinal`, for matching the Vulkan device.
int mygs_cuda_device_uuid(int ordinal, unsigned char out[16], char* err, size_t len) {
	if (!load(err, len)) return 0;
	CUdevice device;
	CUuuid   id;
	CUresult r = cu.DeviceGet(&device, ordinal);
	if (r == CUDA_SUCCESS) r = cu.DeviceGetUuid(&id, device);
	if (r != CUDA_SUCCESS) {
		error_text(err, len, "cuDeviceGetUuid", r);
		return 0;
	}
	memcpy(out, id.bytes, 16);
	return 1;
}

void mygs_cuda_staging_free(struct mygs_cuda_staging* s) {
	if (s == NULL) return;
	if (cu.CtxPushCurrent(s->context) == CUDA_SUCCESS) {
		if (s->stream != NULL) {
			cu.StreamSynchronize(s->stream);
			cu.StreamDestroy(s->stream);
		}
		if (s->done != NULL) cu.EventDestroy(s->done);
		if (s->mapped) cu.MemFree(s->mapped);
		if (s->memory != NULL) cu.DestroyExternalMemory(s->memory);
		CUcontext ignored;
		cu.CtxPopCurrent(&ignored);
	}
	free(s);
}

// Consumes fd (CUDA owns it after import; closed here on failure).
struct mygs_cuda_staging* mygs_cuda_staging_import(void* context, int fd, uint64_t size, char* err, size_t len) {
	if (!load(err, len)) {
		close(fd);
		return NULL;
	}
	struct mygs_cuda_staging* s = calloc(1, sizeof(*s));
	if (s == NULL) {
		close(fd);
		snprintf(err, len, "out of memory");
		return NULL;
	}
	s->context = (CUcontext)context;
	s->size    = size;
	CUresult r = cu.CtxPushCurrent(s->context);
	if (r != CUDA_SUCCESS) {
		close(fd);
		error_text(err, len, "cuCtxPushCurrent", r);
		free(s);
		return NULL;
	}
	const char* stage = "cuStreamCreate";
	r = cu.StreamCreate(&s->stream, CU_STREAM_NON_BLOCKING);
	// A blocking event lets the capture thread sleep instead of spinning per frame.
	if (r == CUDA_SUCCESS) {
		stage = "cuEventCreate";
		r     = cu.EventCreate(&s->done, CU_EVENT_BLOCKING_SYNC | CU_EVENT_DISABLE_TIMING);
	}
	if (r == CUDA_SUCCESS) {
		CUDA_EXTERNAL_MEMORY_HANDLE_DESC desc;
		memset(&desc, 0, sizeof(desc));
		desc.type      = CU_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD;
		desc.handle.fd = fd;
		desc.size      = size;
		desc.flags     = CUDA_EXTERNAL_MEMORY_DEDICATED;
		stage          = "cuImportExternalMemory";
		r              = cu.ImportExternalMemory(&s->memory, &desc);
		if (r != CUDA_SUCCESS) close(fd);
	} else {
		close(fd);
	}
	if (r == CUDA_SUCCESS) {
		CUDA_EXTERNAL_MEMORY_BUFFER_DESC buffer;
		memset(&buffer, 0, sizeof(buffer));
		buffer.size = size;
		stage       = "cuExternalMemoryGetMappedBuffer";
		r           = cu.GetMappedBuffer(&s->mapped, s->memory, &buffer);
	}
	CUcontext ignored;
	cu.CtxPopCurrent(&ignored);
	if (r != CUDA_SUCCESS) {
		error_text(err, len, stage, r);
		mygs_cuda_staging_free(s);
		return NULL;
	}
	return s;
}

// 2D copy from staging (at src_offset) into an encoder frame plane, finished on return.
int mygs_cuda_staging_copy(struct mygs_cuda_staging* s, uint64_t src_offset, size_t src_pitch, uint64_t dst,
                          size_t dst_pitch, size_t row_bytes, size_t rows, char* err, size_t len) {
	if (src_offset + (uint64_t)src_pitch * (rows ? rows - 1 : 0) + row_bytes > s->size) {
		snprintf(err, len, "plane outside staging buffer");
		return 0;
	}
	CUresult r = cu.CtxPushCurrent(s->context);
	if (r != CUDA_SUCCESS) {
		error_text(err, len, "cuCtxPushCurrent", r);
		return 0;
	}
	CUDA_MEMCPY2D copy;
	memset(&copy, 0, sizeof(copy));
	copy.srcMemoryType = CU_MEMORYTYPE_DEVICE;
	copy.srcDevice     = s->mapped + src_offset;
	copy.srcPitch      = src_pitch;
	copy.dstMemoryType = CU_MEMORYTYPE_DEVICE;
	copy.dstDevice     = (CUdeviceptr)dst;
	copy.dstPitch      = dst_pitch;
	copy.WidthInBytes  = row_bytes;
	copy.Height        = rows;
	const char* stage  = "cuMemcpy2DAsync";
	r = cu.Memcpy2DAsync(&copy, s->stream);
	if (r == CUDA_SUCCESS) {
		stage = "cuEventRecord";
		r     = cu.EventRecord(s->done, s->stream);
	}
	if (r == CUDA_SUCCESS) {
		stage = "cuEventSynchronize";
		r     = cu.EventSynchronize(s->done);
	}
	CUcontext ignored;
	cu.CtxPopCurrent(&ignored);
	if (r != CUDA_SUCCESS) {
		error_text(err, len, stage, r);
		return 0;
	}
	return 1;
}
#else
int mygs_cuda_device_uuid(int ordinal, unsigned char out[16], char* err, size_t len) {
	(void)ordinal, (void)out;
	snprintf(err, len, "this MyGS host was built without CUDA headers");
	return 0;
}
void* mygs_cuda_staging_import(void* context, int fd, uint64_t size, char* err, size_t len) {
	(void)context, (void)size;
	close(fd);
	snprintf(err, len, "this MyGS host was built without CUDA headers");
	return NULL;
}
int mygs_cuda_staging_copy(void* s, uint64_t src_offset, size_t src_pitch, uint64_t dst, size_t dst_pitch,
                          size_t row_bytes, size_t rows, char* err, size_t len) {
	(void)s, (void)src_offset, (void)src_pitch, (void)dst, (void)dst_pitch, (void)row_bytes, (void)rows;
	snprintf(err, len, "this MyGS host was built without CUDA headers");
	return 0;
}
void mygs_cuda_staging_free(void* s) { (void)s; }
#endif
