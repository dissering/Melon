#ifndef MELON_RUNTIME_PROCESS_DIAGNOSTICS_H_
#define MELON_RUNTIME_PROCESS_DIAGNOSTICS_H_

namespace melon::runtime {

enum class ProcessDiagnosticStage { kStartup, kNativeRuntime, kShutdown };

// Installs a diagnostic handler only if SIGXCPU still has its default action.
// The handler logs to stderr and re-delivers SIGXCPU with the default action.
void InstallCpuLimitDiagnostics();
void LogProcessDiagnostics(ProcessDiagnosticStage stage);

}  // namespace melon::runtime

#endif  // MELON_RUNTIME_PROCESS_DIAGNOSTICS_H_
