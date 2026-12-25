/* Independent implementation against the documented libei 1.0 sender API.
 * Only connects to the explicitly supplied session compositor socket. */
#include <libei.h>
#include <stdlib.h>
#include <errno.h>
#include <stdint.h>

struct mygs_ei {
    struct ei *context;
    struct ei_device *devices[6]; /* relative, buttons, scroll, keyboard, touch, absolute */
    struct ei_touch *touches[10];
    int disconnected;
    uint32_t sequence;
};
static const enum ei_device_capability caps[6]={EI_DEVICE_CAP_POINTER,EI_DEVICE_CAP_BUTTON,EI_DEVICE_CAP_SCROLL,EI_DEVICE_CAP_KEYBOARD,EI_DEVICE_CAP_TOUCH,EI_DEVICE_CAP_POINTER_ABSOLUTE};
static void clear_device(struct mygs_ei *self,struct ei_device *device) {
    for(unsigned i=0;i<6;i++) {
        if(self->devices[i]!=device)continue;
        if(i==4)for(unsigned j=0;j<10;j++)if(self->touches[j]){ei_touch_unref(self->touches[j]);self->touches[j]=NULL;}
        ei_device_unref(self->devices[i]);self->devices[i]=NULL;
    }
}
int mygs_ei_pump(struct mygs_ei *self) {
    ei_dispatch(self->context);
    struct ei_event *event;
    unsigned count=0;
    while(count++<1024 && (event=ei_get_event(self->context))) {
        enum ei_event_type type=ei_event_get_type(event);
        struct ei_device *device=ei_event_get_device(event);
        if(type==EI_EVENT_DISCONNECT)self->disconnected=1;
        else if(type==EI_EVENT_SEAT_ADDED) {
            struct ei_seat *seat=ei_event_get_seat(event);
            /* Unavailable capabilities are ignored by libei per API contract. */
            ei_seat_bind_capabilities(seat,EI_DEVICE_CAP_POINTER,EI_DEVICE_CAP_BUTTON,EI_DEVICE_CAP_SCROLL,EI_DEVICE_CAP_KEYBOARD,EI_DEVICE_CAP_TOUCH,EI_DEVICE_CAP_POINTER_ABSOLUTE,NULL);
        } else if(type==EI_EVENT_DEVICE_RESUMED) {
            ei_device_start_emulating(device,++self->sequence);
            for(unsigned i=0;i<6;i++)if(ei_device_has_capability(device,caps[i])) {
                if(self->devices[i])ei_device_unref(self->devices[i]);
                self->devices[i]=ei_device_ref(device);
            }
        } else if(type==EI_EVENT_DEVICE_PAUSED||type==EI_EVENT_DEVICE_REMOVED)clear_device(self,device);
        ei_event_unref(event);
    }
    return self->disconnected?-ENOTCONN:0;
}
void *mygs_ei_open(const char *path) {
    struct mygs_ei *self=calloc(1,sizeof(*self));if(!self)return NULL;
    self->context=ei_new_sender(NULL);if(!self->context){free(self);return NULL;}
    ei_configure_name(self->context,"MyGS isolated game input");
    if(ei_setup_backend_socket(self->context,path)!=0){ei_unref(self->context);free(self);return NULL;}
    return self;
}
unsigned mygs_ei_capabilities(struct mygs_ei *self) {
    unsigned mask=0;for(unsigned i=0;i<6;i++)if(self->devices[i])mask|=1u<<i;return mask;
}
int mygs_ei_event(struct mygs_ei *self,unsigned type,unsigned code,int value) {
    if(self->disconnected)return -ENOTCONN;
    struct ei_device *device=NULL;
    if(type==1 && code<256) {
        device=self->devices[3];if(!device)return -ENOTSUP;
        ei_device_keyboard_key(device,code,value!=0);
    } else if(type==1 && code>=272 && code<=276) {
        device=self->devices[1];if(!device)return -ENOTSUP;
        ei_device_button_button(device,code,value!=0);
    } else if(type==2 && (code==0||code==1)) {
        device=self->devices[0];if(!device)return -ENOTSUP;
        ei_device_pointer_motion(device,code==0?value:0,code==1?value:0);
    } else if(type==2 && (code==6||code==8)) {
        device=self->devices[2];if(!device)return -ENOTSUP;
        ei_device_scroll_discrete(device,code==6?value*120:0,code==8?-value*120:0);
    } else if(type==2 && (code==11||code==12)) {
        /* REL_WHEEL_HI_RES / REL_HWHEEL_HI_RES: already 1/120 notch units. */
        device=self->devices[2];if(!device)return -ENOTSUP;
        ei_device_scroll_discrete(device,code==12?value:0,code==11?-value:0);
    } else return -EINVAL;
    return 0;
}
int mygs_ei_touch(struct mygs_ei *self,unsigned id,int action,double x,double y) {
    if(id>=10)return -EINVAL;
    struct ei_device *device=self->devices[4];if(!device)return -ENOTSUP;
    if(action==0) {
        if(self->touches[id]){ei_touch_up(self->touches[id]);ei_touch_unref(self->touches[id]);self->touches[id]=NULL;}
        return 0;
    }
    struct ei_region *region=ei_device_get_region(device,0);if(!region)return -ENOTSUP;
    uint32_t width=ei_region_get_width(region),height=ei_region_get_height(region);
    if(width==0||height==0)return -ENOTSUP;
    x=ei_region_get_x(region)+x*(width-1);y=ei_region_get_y(region)+y*(height-1);
    if(!self->touches[id]) {
        self->touches[id]=ei_device_touch_new(device);if(!self->touches[id])return -ENOMEM;
        ei_touch_down(self->touches[id],x,y);
    } else ei_touch_motion(self->touches[id],x,y);
    return 0;
}
/* Normalized 0..1 position on the absolute pointer's first region. */
int mygs_ei_pointer_absolute(struct mygs_ei *self,double x,double y) {
    if(self->disconnected)return -ENOTCONN;
    struct ei_device *device=self->devices[5];if(!device)return -ENOTSUP;
    struct ei_region *region=ei_device_get_region(device,0);if(!region)return -ENOTSUP;
    uint32_t width=ei_region_get_width(region),height=ei_region_get_height(region);
    if(width==0||height==0)return -ENOTSUP;
    ei_device_pointer_motion_absolute(device,ei_region_get_x(region)+x*(width-1),ei_region_get_y(region)+y*(height-1));
    return 0;
}
void mygs_ei_frame(struct mygs_ei *self) {
    for(unsigned i=0;i<6;i++)if(self->devices[i]) {
        int seen=0;for(unsigned j=0;j<i;j++)if(self->devices[j]==self->devices[i])seen=1;
        if(!seen)ei_device_frame(self->devices[i],ei_now(self->context));
    }
    ei_dispatch(self->context);
}
void mygs_ei_close(struct mygs_ei *self) {
    if(!self)return;
    for(unsigned i=0;i<10;i++)if(self->touches[i]){ei_touch_unref(self->touches[i]);}
    for(unsigned i=0;i<6;i++)if(self->devices[i]) {
        int seen=0;for(unsigned j=0;j<i;j++)if(self->devices[j]==self->devices[i])seen=1;
        if(!seen)ei_device_stop_emulating(self->devices[i]);
    }
    for(unsigned i=0;i<6;i++)if(self->devices[i])ei_device_unref(self->devices[i]);
    ei_unref(self->context);free(self);
}
