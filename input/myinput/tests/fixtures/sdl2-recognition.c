/* Recognition only: no joystick/controller open, updates, or emitted input. */
#include <dlfcn.h>
#include <stdio.h>
#include <string.h>
int main(int argc, char **argv) {
    if (argc != 2 && argc != 3) return 2;
    void *s = dlopen(argv[1], RTLD_NOW); if (!s) {fprintf(stderr,"%s\n",dlerror());return 3;}
    int (*hint)(const char*,const char*) = dlsym(s,"SDL_SetHint");
    int (*init)(unsigned) = dlsym(s,"SDL_Init");
    int (*init_subsystem)(unsigned) = dlsym(s,"SDL_InitSubSystem");
    int (*count)(void) = dlsym(s,"SDL_NumJoysticks");
    const char *(*name)(int) = dlsym(s,"SDL_JoystickNameForIndex");
    int (*recognized)(int) = dlsym(s,"SDL_IsGameController");
    char *(*mapping)(int) = dlsym(s,"SDL_GameControllerMappingForDeviceIndex");
    void (*quit)(void) = dlsym(s,"SDL_Quit");
    if (!hint || !init || !init_subsystem || !count || !name || !recognized || !mapping || !quit) return 4;
    if (argc == 2) hint("SDL_JOYSTICK_HIDAPI","0");
    int video_first = argc == 3 && !strcmp(argv[2], "video-first");
    if (video_first) {
        /* The harness selects the dummy video driver: no window or GPU. */
        if (init(0x20)) return 6;
    }
    if ((video_first ? init_subsystem(0x2000) : init(0x2000))) return 5;
    printf("{\"sdl\":2,\"devices\":[");
    for (int i=0;i<count();i++) {
        char *value = mapping(i);
        printf("%s{\"name\":\"%s\",\"recognized\":%s,\"mapping\":\"%s\"}",
               i?",":"",name(i),recognized(i)?"true":"false",value?value:"");
    }
    puts("]}"); quit(); dlclose(s); return 0;
}
