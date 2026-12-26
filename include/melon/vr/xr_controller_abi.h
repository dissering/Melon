#ifndef MELON_VR_XR_CONTROLLER_ABI_H_
#define MELON_VR_XR_CONTROLLER_ABI_H_

#include <stddef.h>
#include <stdint.h>


#ifdef __cplusplus
extern "C" {
#endif

#define MELON_VR_CONTROLLER_MAX_EDGES 64
#define MELON_VR_CONTROLLER_BUTTON_COUNT 8
#define MELON_VR_CONTROLLER_AXIS_COUNT 6

enum {
  MELON_VR_BUTTON_TRIGGER = 0,
  MELON_VR_BUTTON_SQUEEZE = 1,
  MELON_VR_BUTTON_THUMBSTICK = 2,
  MELON_VR_BUTTON_FACE_NORTH = 3,
  MELON_VR_BUTTON_FACE_SOUTH = 4,
  MELON_VR_BUTTON_FACE_EAST = 5,
  MELON_VR_BUTTON_FACE_WEST = 6,
  MELON_VR_BUTTON_MENU = 7
};

typedef struct MelonVrControllerEdge {
  int32_t hand;
  int32_t button;
  int32_t pressed;
} MelonVrControllerEdge;

typedef struct MelonVrControllerDelivery {
  uint64_t frame;
  uint64_t session_generation;
  int32_t connected[2];
  int32_t connection_changed[2];
  int32_t button_levels[2][MELON_VR_CONTROLLER_BUTTON_COUNT];
  float axes[MELON_VR_CONTROLLER_AXIS_COUNT];
  int32_t axes_valid[2];
  int32_t resync;
  int32_t edge_count;
  MelonVrControllerEdge edges[MELON_VR_CONTROLLER_MAX_EDGES];
} MelonVrControllerDelivery;

typedef int32_t (*MelonVrControllerPopFn)(MelonVrControllerDelivery *out);

typedef void (*MelonVrControllerHapticsFn)(int32_t hand, float amplitude,
                                              uint64_t duration_ns,
                                              float frequency_hz);
typedef void (*MelonVrControllerStopHapticsFn)(int32_t hand);

#ifdef __cplusplus
}
#endif

#endif
