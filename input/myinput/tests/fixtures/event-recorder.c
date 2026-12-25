/* Synthetic native Wayland input recipient, no user data or games. */
#include <SDL3/SDL.h>
#include <stdio.h>
int main(int argc,char **argv) {
    if(argc!=2)return 2;
    if(!SDL_Init(SDL_INIT_VIDEO|SDL_INIT_EVENTS))return 3;
    SDL_Window *window=SDL_CreateWindow("MyGS isolated input fixture",640,360,0);
    if(!window)return 4;
    SDL_Renderer *renderer=SDL_CreateRenderer(window,NULL);if(!renderer)return 5;
    SDL_SetRenderDrawColor(renderer,20,30,40,255);SDL_RenderClear(renderer);SDL_RenderPresent(renderer);
    FILE *log=fopen(argv[1],"w");if(!log)return 6;
    fprintf(log,"ready\n");fflush(log);
    Uint64 start=SDL_GetTicks();
    while(SDL_GetTicks()-start<12000) {
        SDL_Event event;
        while(SDL_PollEvent(&event)) {
            if(event.type==SDL_EVENT_KEY_DOWN||event.type==SDL_EVENT_KEY_UP) {fprintf(log,"key %u %u\n",event.type,event.key.scancode);fflush(log);}
            if(event.type==SDL_EVENT_MOUSE_MOTION) {fprintf(log,"mouse %.0f %.0f\n",event.motion.xrel,event.motion.yrel);fflush(log);}
            if(event.type==SDL_EVENT_MOUSE_BUTTON_DOWN||event.type==SDL_EVENT_MOUSE_BUTTON_UP){fprintf(log,"button %u %u\n",event.type,event.button.button);fflush(log);}
            if(event.type==SDL_EVENT_FINGER_DOWN||event.type==SDL_EVENT_FINGER_UP||event.type==SDL_EVENT_FINGER_MOTION){fprintf(log,"touch %u %.2f %.2f\n",event.type,event.tfinger.x,event.tfinger.y);fflush(log);}
        }
        SDL_Delay(5);
    }
    fclose(log);SDL_DestroyRenderer(renderer);SDL_DestroyWindow(window);SDL_Quit();return 0;
}
