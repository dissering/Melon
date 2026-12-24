#ifndef MELON_UI_PLUGINS_PAGE_H_
#define MELON_UI_PLUGINS_PAGE_H_

#include <gtk/gtk.h>

#include <filesystem>
#include <functional>
#include <string>

namespace melon {
namespace ui {

struct PluginsPageHost {
  std::filesystem::path plugins_dir;
  std::filesystem::path storage_dir;
  std::function<void(const std::string&)> toast;
  std::function<void(const std::string&)> show_error;
};

// The Plugins page: a list, and a page per plugin pushed over it.
GtkWidget* BuildPluginsPage(PluginsPageHost host);

}
}

#endif
