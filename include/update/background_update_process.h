#ifndef MELON_UPDATE_BACKGROUND_UPDATE_PROCESS_H_
#define MELON_UPDATE_BACKGROUND_UPDATE_PROCESS_H_

#include <sys/types.h>

namespace melon::update {

bool EnterBackgroundUpdateMode(pid_t parent);

}

#endif
