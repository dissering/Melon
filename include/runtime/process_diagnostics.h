#ifndef MELON_RUNTIME_PROCESS_DIAGNOSTICS_H_
#define MELON_RUNTIME_PROCESS_DIAGNOSTICS_H_

namespace melon::runtime {

enum class ProcessDiagnosticStage { kStartup, kNativeRuntime, kShutdown };

void InstallCpuLimitDiagnostics();
void LogProcessDiagnostics(ProcessDiagnosticStage stage);

}

#endif
