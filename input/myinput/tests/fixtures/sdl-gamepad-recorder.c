/* Reads only the exact event path passed by the owned-pad test. No video/audio. */
#include <SDL3/SDL.h>
#include <stdio.h>
#include <string.h>
int main(int argc,char **argv) {
    if(argc!=2)return 2;
    SDL_SetHint(SDL_HINT_JOYSTICK_HIDAPI,"0");
    SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS,"1");
    if(!SDL_Init(SDL_INIT_GAMEPAD)) {fprintf(stderr,"SDL init: %s\n",SDL_GetError());return 3;}
    int count=0;SDL_JoystickID *ids=SDL_GetJoysticks(&count);
    for(int i=0;i<count;i++) {
        const char *path=SDL_GetJoystickPathForID(ids[i]);
        if(!path||strcmp(path,argv[1]))continue;
        char guid[33];SDL_GUIDToString(SDL_GetJoystickGUIDForID(ids[i]),guid,sizeof(guid));
        if(!SDL_IsGamepad(ids[i])) {printf("{\"recognized\":false,\"guid\":\"%s\"}\n",guid);SDL_free(ids);SDL_Quit();return 7;}
        SDL_Gamepad *pad=SDL_OpenGamepad(ids[i]);if(!pad)return 4;
        printf("ready\n");fflush(stdout);if(getchar()==EOF)return 6;
        for(int n=0;n<20;n++){SDL_PumpEvents();SDL_UpdateGamepads();SDL_Delay(5);}
        int gamepad_count=0;SDL_JoystickID *gamepads=SDL_GetGamepads(&gamepad_count);int enumerated=0;
        for(int n=0;n<gamepad_count;n++)if(gamepads[n]==ids[i])enumerated=1;
        char *mapping=SDL_GetGamepadMapping(pad);
        printf("{\"recognized\":true,\"enumerated\":%s,\"guid\":\"%s\",\"south\":%d,\"west\":%d,\"north\":%d,\"right_shoulder\":%d,\"dpad_right\":%d,\"dpad_up\":%d,\"left_x\":%d,\"left_y\":%d,\"right_x\":%d,\"right_y\":%d,\"left_trigger\":%d,\"right_trigger\":%d}\n",enumerated?"true":"false",guid,SDL_GetGamepadButton(pad,SDL_GAMEPAD_BUTTON_SOUTH),SDL_GetGamepadButton(pad,SDL_GAMEPAD_BUTTON_WEST),SDL_GetGamepadButton(pad,SDL_GAMEPAD_BUTTON_NORTH),SDL_GetGamepadButton(pad,SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER),SDL_GetGamepadButton(pad,SDL_GAMEPAD_BUTTON_DPAD_RIGHT),SDL_GetGamepadButton(pad,SDL_GAMEPAD_BUTTON_DPAD_UP),SDL_GetGamepadAxis(pad,SDL_GAMEPAD_AXIS_LEFTX),SDL_GetGamepadAxis(pad,SDL_GAMEPAD_AXIS_LEFTY),SDL_GetGamepadAxis(pad,SDL_GAMEPAD_AXIS_RIGHTX),SDL_GetGamepadAxis(pad,SDL_GAMEPAD_AXIS_RIGHTY),SDL_GetGamepadAxis(pad,SDL_GAMEPAD_AXIS_LEFT_TRIGGER),SDL_GetGamepadAxis(pad,SDL_GAMEPAD_AXIS_RIGHT_TRIGGER));
        if(mapping){fprintf(stderr,"owned mapping: %s\n",mapping);SDL_free(mapping);}
        SDL_CloseGamepad(pad);SDL_free(gamepads);SDL_free(ids);SDL_Quit();return 0;
    }
    SDL_free(ids);SDL_Quit();fprintf(stderr,"owned joystick path was not enumerated\n");return 5;
}
