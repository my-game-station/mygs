/* C callers for the stand-in's struct-returning methods, built by the system compiler so
 * the unit tests check our returns against the C ABI a C++ game uses. MIT. */
#include <stdbool.h>
#include <stdint.h>
#include <string.h>

#pragma pack(push, 1)
typedef struct { bool state, active; } digital_t;
typedef struct { int mode; float x, y; bool active; } analog_t;
typedef struct { float quat[4], accel[3], vel[3]; } motion_t;
#pragma pack(pop)

typedef void *(*slot_t)(void);
#define METHOD(type, object, slot) ((type)((*(slot_t **)(object))[slot]))

void probe_digital(void *object, int slot, uint64_t pad, uint64_t action, unsigned char *out) {
    digital_t d = METHOD(digital_t (*)(void *, uint64_t, uint64_t), object, slot)(object, pad, action);
    memcpy(out, &d, sizeof d);
}

void probe_analog(void *object, int slot, uint64_t pad, uint64_t action, unsigned char *out) {
    analog_t a = METHOD(analog_t (*)(void *, uint64_t, uint64_t), object, slot)(object, pad, action);
    memcpy(out, &a, sizeof a);
}

void probe_motion(void *object, int slot, uint64_t pad, uint64_t unused, unsigned char *out) {
    (void)unused;
    motion_t m = METHOD(motion_t (*)(void *, uint64_t), object, slot)(object, pad);
    memcpy(out, &m, sizeof m);
}
