#ifndef MELON_VR_ROBLOX_VR_DEVICE_BRIDGE_INTERNAL_H_
#define MELON_VR_ROBLOX_VR_DEVICE_BRIDGE_INTERNAL_H_

#include <cstddef>
#include <cstdint>
#include <string>
#include <string_view>

#include "melon/vr/vr_pose_math.h"
#include "melon/vr/xr_controller.h"
#include "vr/roblox_vr_address_resolver.h"

namespace melon::vr { struct ScriptedPoseSample; }
namespace melon::vr::internal {

std::string ValidateVrAddresses(const VrImageView& view,
                                const VrAddresses& addresses);

int ReadPointerHandIndex(const void* service, const VrAddresses& addresses);
float ReadCameraHeadScale(const void* camera, const VrAddresses& addresses);

bool EnableNamedFastFlag(std::uintptr_t image_base, std::uintptr_t rva,
                         std::string_view name);

inline constexpr std::int32_t kUserInputTypeGamepad1 = 12;
inline constexpr std::int32_t kVibrationMotorLeftHand = 4;
inline constexpr std::int32_t kVibrationMotorRightHand = 5;

enum class MotorIntensityAbi {
  kNone,
  kSharedTuple,
  kTupleSpan,
};
struct MotorIntensityReader {
  std::uintptr_t rva = 0;
  MotorIntensityAbi abi = MotorIntensityAbi::kNone;
};

MotorIntensityReader FindMotorIntensityReader(const std::uint8_t* image,
                                              std::size_t image_size,
                                              std::uintptr_t scan_rva,
                                              std::size_t scan_size);
std::uintptr_t FindSetMotorDescriptor(const std::uint8_t* image,
                                      std::size_t image_size,
                                      std::uintptr_t scan_rva,
                                      std::size_t scan_size);
std::size_t SetMotorDescriptorSlot(std::uintptr_t image_base,
                                   std::uintptr_t descriptor_rva,
                                   bool (*is_code)(std::uintptr_t image_base,
                                                   std::uintptr_t rva));

pose::Quat ComputeHandRecordOrientation(const VrHandPose& source,
                                        float native_pitch_deg);
float GetHandPitchOffsetDeg();
void NoteNativeHandPitchDeg(int degrees);
float NativeHandPitchDeg();

bool ApplyXrPose(void* state, const ScriptedPoseSample& pose);
bool ApplyAimToWorldFrame(float* frame, const VrHandPose& hand,
                         float head_scale, float native_hand_pitch_degrees,
                         int hand_index = 1);

inline constexpr std::size_t kObjectNameOffset = 0x8;
inline constexpr std::size_t kObjectTypeOffset = 0x10;
inline constexpr std::uint32_t kExpectedObjectType = 6;
inline constexpr std::size_t kStateOffset = 0x14;
inline constexpr std::size_t kStateCopySize = 0x138;
inline constexpr std::size_t kStateReadyOffsetInCopy = 0x133;
inline constexpr std::size_t kPoseRecordStride = 0x20;
inline constexpr std::size_t kHeadRecordOffset = 0x00;
inline constexpr std::size_t kExtraRecordOffset = 0x20;
inline constexpr std::size_t kLeftHandRecordOffset = 0x40;
inline constexpr std::size_t kRightHandRecordOffset = 0x60;
inline constexpr std::size_t kRecordValidOffset = 0x00;
inline constexpr std::size_t kRecordPositionOffset = 0x04;
inline constexpr std::size_t kRecordOrientationOffset = 0x10;
inline constexpr std::size_t kReadyByteOffset = 0x147;
inline constexpr std::size_t kFramebufferSlotOffset = 0x150;
inline constexpr std::size_t kTextureSlotOffset = 0x170;
inline constexpr std::size_t kEyeSlotStride = 0x10;
inline constexpr std::size_t kWidthOffset = 0x190;
inline constexpr std::size_t kHeightOffset = 0x194;
inline constexpr std::size_t kGraphicsDeviceOffset = 0x198;
inline constexpr std::size_t kEye0ViewOffset = 0x10c;
inline constexpr std::size_t kEye1ViewOffset = 0x118;
inline constexpr std::size_t kEye0ProjectionOffset = 0x124;
inline constexpr std::size_t kEye1ProjectionOffset = 0x134;
inline constexpr std::size_t kFieldOfViewOffset = 0x1a0;
inline constexpr std::size_t kHalfInterpupillaryOffset = 0x1b8;

inline constexpr std::size_t kStateGetterVtableSlot = 0x28;
inline constexpr std::size_t kEyeGetterVtableSlot = 0x48;
inline constexpr std::size_t kEyeInitializerVtableSlot = 0xd0;

inline constexpr std::size_t kStateGetterContractSize = 33;
inline constexpr std::size_t kEyeGetterContractSize = 16;
inline constexpr std::size_t kConstructorContractSize = 664;
inline constexpr std::size_t kInitializerContractSize = 700;

enum class EyeResourceState { kEmpty, kReady, kInvalid };
EyeResourceState InspectEyeResources(const void *object);

bool HasExpectedVrStateGetterContract(const std::uint8_t* code,
                                      std::size_t size,
                                      const VrAddresses& addresses);

bool HasExpectedVrEyeGetterContract(const std::uint8_t *code, std::size_t size);

bool HasExpectedVrConstructorContract(
    const std::uint8_t* code, std::size_t size, const VrAddresses& addresses);

bool HasExpectedVrPointerContract(const std::uint8_t* code, std::size_t size,
                                  const VrAddresses& addresses);

bool HasExpectedVrEyeInitializerContract(const std::uint8_t* code,
                                         std::size_t size,
                                         const VrAddresses& addresses);

bool HasExpectedVrDebugDeviceVtable(const std::uintptr_t* vtable,
                                    std::uintptr_t image_base,
                                    const VrAddresses& addresses);

}

#endif
