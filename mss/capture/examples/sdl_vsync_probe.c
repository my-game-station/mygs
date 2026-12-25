/* Independent synthetic workload probe. No frame timer: RenderPresent VSync drives it. */
#include <SDL3/SDL.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <math.h>
#include <time.h>
#include <stdlib.h>
static atomic_bool tone;
static uint64_t audio_sample;
static uint64_t mono_ns(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return(uint64_t)t.tv_sec*1000000000ULL+t.tv_nsec;}
static int active(double t){static const double event[][2]={{.4,.08},{1.3,.12},{2.9,.10},{4.7,.16},{6.8,.09}};for(unsigned i=0;i<5;i++)if(t>=event[i][0]&&t<=event[i][0]+event[i][1])return 1;return 0;}
static void audio_callback(void*user,SDL_AudioStream*stream,int additional,int total){(void)user;(void)total;int16_t pcm[512];while(additional>0){int count=additional/4;if(count>256)count=256;if(count<=0)break;const int enabled=atomic_load(&tone);for(int i=0;i<count;i++){int16_t value=enabled?(int16_t)(sin((double)audio_sample*440.0*6.283185307179586/48000.0)*12000.0):0;pcm[2*i]=pcm[2*i+1]=value;audio_sample++;}if(!SDL_PutAudioStreamData(stream,pcm,count*4))break;additional-=count*4;}}
int main(int argc,char**argv){
 if(argc!=2)return 2;SDL_SetHint(SDL_HINT_VIDEO_DRIVER,"x11");if(!SDL_Init(SDL_INIT_VIDEO|SDL_INIT_AUDIO)){fprintf(stderr,"SDLinit:%s\n",SDL_GetError());return 3;}
 SDL_Window*window=SDL_CreateWindow("MyGS private VSync workload",320,180,0);if(!window){fprintf(stderr,"window:%s\n",SDL_GetError());return 4;}
 SDL_Renderer*renderer=SDL_CreateRenderer(window,"opengl");if(!renderer){fprintf(stderr,"renderer:%s\n",SDL_GetError());return 5;}
 const int vsync=SDL_SetRenderVSync(renderer,1);SDL_AudioSpec spec={SDL_AUDIO_S16,2,48000};SDL_AudioStream*audio=SDL_OpenAudioDeviceStream(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,&spec,audio_callback,NULL);if(audio)SDL_ResumeAudioStreamDevice(audio);
 FILE*log=fopen(argv[1],"w");if(!log)return 6;fprintf(log,"{\"event\":\"start\",\"vsync_enabled\":%s,\"renderer\":\"%s\",\"audio\":%s}\n",vsync?"true":"false",SDL_GetRendererName(renderer),audio?"true":"false");fflush(log);
 const uint64_t began=mono_ns();uint64_t frame=0;while(mono_ns()-began<10000000000ULL){SDL_Event event;while(SDL_PollEvent(&event)){}const uint64_t start=mono_ns();const int white=active((double)(start-began)/1e9);atomic_store(&tone,white);SDL_SetRenderDrawColor(renderer,white?255:0,white?255:0,white?255:0,255);SDL_RenderClear(renderer);SDL_RenderPresent(renderer);fprintf(log,"{\"event\":\"frame\",\"frame\":%llu,\"start_ns\":%llu,\"present_returned_ns\":%llu,\"marker\":%s}\n",(unsigned long long)frame,(unsigned long long)start,(unsigned long long)mono_ns(),white?"true":"false");frame++;if(frame%60==0)fflush(log);}
 atomic_store(&tone,0);fprintf(log,"{\"event\":\"end\",\"frames\":%llu,\"elapsed_ns\":%llu}\n",(unsigned long long)frame,(unsigned long long)(mono_ns()-began));fclose(log);if(audio)SDL_DestroyAudioStream(audio);SDL_DestroyRenderer(renderer);SDL_DestroyWindow(window);SDL_Quit();return 0;
}
