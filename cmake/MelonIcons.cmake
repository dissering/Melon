include_guard(GLOBAL)

# Builds src/ui/icons/*.svg into one GResource and embeds it in a header,
# so the launcher's icons never come from the desktop's icon theme.
find_program(MELON_GLIB_COMPILE_RESOURCES glib-compile-resources REQUIRED)

set(MELON_ICON_SOURCE_DIR "${CMAKE_CURRENT_LIST_DIR}/../src/ui/icons")
file(GLOB MELON_ICON_SVGS CONFIGURE_DEPENDS
  "${MELON_ICON_SOURCE_DIR}/*.svg"
)
list(SORT MELON_ICON_SVGS)

set(MELON_ICON_GENERATED_DIR "${CMAKE_CURRENT_BINARY_DIR}/generated/melon/ui")
file(MAKE_DIRECTORY "${MELON_ICON_GENERATED_DIR}")

set(MELON_ICON_MANIFEST_BODY "")
foreach(svg IN LISTS MELON_ICON_SVGS)
  get_filename_component(name "${svg}" NAME)
  string(APPEND MELON_ICON_MANIFEST_BODY
    "    <file alias=\"scalable/actions/${name}\" preprocess=\"xml-stripblanks\">${name}</file>\n"
  )
endforeach()
file(CONFIGURE OUTPUT "${MELON_ICON_GENERATED_DIR}/melon_icons.gresource.xml"
  CONTENT "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<gresources>
  <gresource prefix=\"/io/github/dissering/Melon/icons\">
${MELON_ICON_MANIFEST_BODY}  </gresource>
</gresources>
")

add_custom_command(
  OUTPUT "${MELON_ICON_GENERATED_DIR}/melon_icons.gresource"
  COMMAND "${MELON_GLIB_COMPILE_RESOURCES}"
    --sourcedir "${MELON_ICON_SOURCE_DIR}"
    --target "${MELON_ICON_GENERATED_DIR}/melon_icons.gresource"
    "${MELON_ICON_GENERATED_DIR}/melon_icons.gresource.xml"
  DEPENDS ${MELON_ICON_SVGS}
    "${MELON_ICON_GENERATED_DIR}/melon_icons.gresource.xml"
  VERBATIM
)
add_custom_command(
  OUTPUT "${MELON_ICON_GENERATED_DIR}/icon_resource_data.h"
  COMMAND "${CMAKE_COMMAND}"
    "-DINPUT=${MELON_ICON_GENERATED_DIR}/melon_icons.gresource"
    "-DOUTPUT=${MELON_ICON_GENERATED_DIR}/icon_resource_data.h"
    -P "${CMAKE_CURRENT_LIST_DIR}/MelonEmbedResource.cmake"
  DEPENDS "${MELON_ICON_GENERATED_DIR}/melon_icons.gresource"
    "${CMAKE_CURRENT_LIST_DIR}/MelonEmbedResource.cmake"
  VERBATIM
)
add_custom_target(melon_icon_resource
  DEPENDS "${MELON_ICON_GENERATED_DIR}/icon_resource_data.h"
)
