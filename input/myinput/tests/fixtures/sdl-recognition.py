"""Recognition only; private /dev must expose only the owned synthetic node."""
import ctypes as C, json, sys
s=C.CDLL(sys.argv[1]); major=int(sys.argv[2])
def f(name, result, args=()):
    fn=getattr(s,name); fn.restype=result; fn.argtypes=args; return fn
hint=f('SDL_SetHint', C.c_int, (C.c_char_p,C.c_char_p))
hint(b'SDL_JOYSTICK_HIDAPI',b'0'); hint(b'SDL_LINUX_JOYSTICK_CLASSIC' if major == 2 else b'SDL_JOYSTICK_LINUX_CLASSIC',b'0')
r=f('SDL_Init',C.c_int,(C.c_uint,))(0x2000)
if (major==2 and r!=0) or (major==3 and not r): raise RuntimeError(f('SDL_GetError',C.c_char_p)())
try:
    if major==2:
        ids=range(f('SDL_NumJoysticks',C.c_int)())
        name=f('SDL_JoystickNameForIndex',C.c_char_p,(C.c_int,))
        recognized=f('SDL_IsGameController',C.c_int,(C.c_int,))
        mapping=f('SDL_GameControllerMappingForDeviceIndex',C.c_char_p,(C.c_int,))
    else:
        count=C.c_int(); ptr=f('SDL_GetJoysticks',C.POINTER(C.c_uint),(C.POINTER(C.c_int),))(C.byref(count))
        ids=[ptr[i] for i in range(count.value)]
        name=f('SDL_GetJoystickNameForID',C.c_char_p,(C.c_uint,))
        recognized=f('SDL_IsGamepad',C.c_bool,(C.c_uint,))
        mapping=f('SDL_GetGamepadMappingForID',C.c_char_p,(C.c_uint,))
    print(json.dumps({'sdl':major,'devices':[{'name':name(i).decode(),'recognized':bool(recognized(i)), 'mapping':(mapping(i) or b'').decode()} for i in ids]}))
finally: f('SDL_Quit',None)()
