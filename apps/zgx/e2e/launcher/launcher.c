/*
 * E2E launcher for a local copy of Crosspond.app.
 *
 * The desktop engine always prepends `-ApplePersistenceIgnoreState YES` on
 * macOS, and Crosspond's command line (clap, crates/cli) rejects it. This
 * small Mach-O executable is the app bundle's CFBundleExecutable: it drops
 * that pair, loads the run's environment from the files beside it (the
 * baseline `e2e-env` and an optional per-test `$HOME/e2e.env`), and execs the
 * real interface binary (`zeron.bin`). Exec keeps the launched pid, so the
 * engine's process ownership, window matching and quit checks all still see
 * one app process.
 */
#include <crt_externs.h>
#include <limits.h>
#include <mach-o/dyld.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void load_env_file(const char *path) {
    FILE *file = fopen(path, "r");
    if (!file) return;
    char line[4096];
    while (fgets(line, sizeof line, file)) {
        size_t len = strlen(line);
        while (len > 0 && (line[len - 1] == '\n' || line[len - 1] == '\r')) line[--len] = '\0';
        if (len == 0 || line[0] == '#') continue;
        char *eq = strchr(line, '=');
        if (!eq) continue;
        *eq = '\0';
        const char *key = line;
        const char *value = eq + 1;
        if (*key) setenv(key, value, 1);
    }
    fclose(file);
}

int main(int argc, char **argv) {
    uint32_t size = PATH_MAX;
    char self[PATH_MAX];
    if (_NSGetExecutablePath(self, &size) != 0) {
        fprintf(stderr, "e2e-launcher: executable path is too long\n");
        return 126;
    }
    char resolved[PATH_MAX];
    if (!realpath(self, resolved)) {
        fprintf(stderr, "e2e-launcher: cannot resolve %s\n", self);
        return 126;
    }
    char *slash = strrchr(resolved, '/');
    if (!slash) return 126;
    *slash = '\0';
    char dir[PATH_MAX];
    snprintf(dir, sizeof dir, "%s", resolved);

    char env_path[PATH_MAX];
    snprintf(env_path, sizeof env_path, "%s/e2e-env", dir);
    load_env_file(env_path);
    const char *home = getenv("HOME");
    if (home && *home) {
        char local[PATH_MAX];
        snprintf(local, sizeof local, "%s/e2e.env", home);
        load_env_file(local);
    }

    char binary[PATH_MAX];
    snprintf(binary, sizeof binary, "%s/zeron.bin", dir);
    char *args[256];
    int n = 0;
    args[n++] = binary;
    for (int i = 1; i < argc && n < 254; i++) {
        if (strcmp(argv[i], "-ApplePersistenceIgnoreState") == 0) {
            if (i + 1 < argc) i++;
            continue;
        }
        args[n++] = argv[i];
    }
    args[n] = NULL;
    execv(binary, args);
    fprintf(stderr, "e2e-launcher: cannot exec %s: ", binary);
    perror("");
    return 127;
}
