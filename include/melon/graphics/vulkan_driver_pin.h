#ifndef MELON_GRAPHICS_VULKAN_DRIVER_PIN_H_
#define MELON_GRAPHICS_VULKAN_DRIVER_PIN_H_

namespace melon::graphics {

bool PinLoadedLibrary(const char* name);

void PinLoadedVulkanDrivers();

}

#endif
