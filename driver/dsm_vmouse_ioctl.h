/*
 * DualSense Mouse — shared user-mode <-> driver protocol.
 *
 * This header is the single source of truth for the IOCTL contract between
 * the application (src/driver.rs) and the virtual HID driver
 * (driver/vmouse/dsmvmouse.c). Keep both sides in sync:
 *   GUID_DEVINTERFACE_DSM_VMOUSE  {6b1f9c2e-3d4a-4c8b-9f61-2a7d5e0c8a41}
 *   IOCTL_DSM_VMOUSE_PING         0x00222000  (ABI version u32)
 *   IOCTL_DSM_VMOUSE_INPUT        0x00222004  (struct dsm_vmouse_input, 12 bytes)
 *   IOCTL_DSM_VMOUSE_RESET        0x00222008  (release mouse buttons + center gamepad)
 *   IOCTL_DSM_VMOUSE_GAMEPAD      0x0022200C  (struct dsm_vmouse_gamepad_input, 16 bytes)
 *   IOCTL_DSM_VMOUSE_SET_MODE     0x00222010  (in: u32 gamepad emulation mode)
 *   IOCTL_DSM_VMOUSE_GET_MODE     0x00222014  (out: u32 gamepad emulation mode)
 *   IOCTL_DSM_VMOUSE_GET_FEEDBACK 0x00222018  (out: struct dsm_vmouse_feedback, 8 bytes)
 *
 * ABI history:
 *   ABI 1 (driver 1.0.x): mouse HID collection only (Report ID 1).
 *   ABI 2 (driver 1.1.x): adds the HID Game Pad collection (Report ID 2) and
 *                         IOCTL_DSM_VMOUSE_GAMEPAD. The mouse protocol and
 *                         all previous IOCTLs are unchanged.
 *   ABI 3 (driver 1.2.x): gamepad emulation mode (SET_MODE/GET_MODE):
 *                         0 = generic DSM HID gamepad (6 axes, 16 buttons),
 *                         1 = Logitech RumblePad 2 compatible gamepad
 *                         (VID 046D / PID C218, Joystick TLC, 4 axes,
 *                         12 buttons, hat and the canonical HID PID 1.0
 *                         force-feedback block: output reports 0x11..0x1E,
 *                         feature reports Create New Effect 0x11, Block Load
 *                         0x12, Pool 0x13, State 0x14; the INF registers the
 *                         matching DirectInput OEMForceFeedback entry so
 *                         pid.dll exposes FFB); and a feedback readback channel
 *                         (GET_FEEDBACK) that exposes the rumble strength
 *                         requested by legacy games via DirectInput force
 *                         feedback so the app can drive the physical controller
 *                         motors.
 */
#ifndef DSM_VMOUSE_IOCTL_H
#define DSM_VMOUSE_IOCTL_H

#include <guiddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* {6b1f9c2e-3d4a-4c8b-9f61-2a7d5e0c8a41} */
DEFINE_GUID(GUID_DEVINTERFACE_DSM_VMOUSE,
            0x6b1f9c2e, 0x3d4a, 0x4c8b, 0x9f, 0x61, 0x2a, 0x7d, 0x5e, 0x0c, 0x8a, 0x41);

#define DSM_VMOUSE_ABI_VERSION 3u
/* Oldest driver ABI the application still accepts (mouse-only fallback). */
#define DSM_VMOUSE_ABI_MIN_VERSION 1u
/* First ABI with the HID Game Pad collection + GAMEPAD IOCTL. */
#define DSM_VMOUSE_ABI_GAMEPAD_VERSION 2u
/* First ABI with emulation modes + force-feedback readback. */
#define DSM_VMOUSE_ABI_FEEDBACK_VERSION 3u

/* CTL_CODE(FILE_DEVICE_UNKNOWN=0x22, function, METHOD_BUFFERED=0, FILE_ANY_ACCESS=0) */
#define DSM_VMOUSE_CTL_CODE(function) \
    (((0x22u) << 16) | (((function) & 0x0FFFu) << 2))

#define IOCTL_DSM_VMOUSE_PING   DSM_VMOUSE_CTL_CODE(0x800) /* out: u32 ABI version */
#define IOCTL_DSM_VMOUSE_INPUT  DSM_VMOUSE_CTL_CODE(0x801) /* in:  struct dsm_vmouse_input */
#define IOCTL_DSM_VMOUSE_RESET  DSM_VMOUSE_CTL_CODE(0x802) /* releases mouse buttons, centers gamepad */
#define IOCTL_DSM_VMOUSE_GAMEPAD DSM_VMOUSE_CTL_CODE(0x803) /* in:  struct dsm_vmouse_gamepad_input */
#define IOCTL_DSM_VMOUSE_SET_MODE DSM_VMOUSE_CTL_CODE(0x804) /* in:  u32 gamepad emulation mode */
#define IOCTL_DSM_VMOUSE_GET_MODE DSM_VMOUSE_CTL_CODE(0x805) /* out: u32 gamepad emulation mode */
#define IOCTL_DSM_VMOUSE_GET_FEEDBACK DSM_VMOUSE_CTL_CODE(0x806) /* out: struct dsm_vmouse_feedback */

/* Gamepad emulation modes for IOCTL_DSM_VMOUSE_SET_MODE / GET_MODE. */
#define DSM_GAMEPAD_MODE_GENERIC    0u /* ABI 2 descriptor: 16 buttons, 6 axes */
#define DSM_GAMEPAD_MODE_RUMBLEPAD2 1u /* Logitech RumblePad 2 + HID PID FFB */

/* Button bits in dsm_vmouse_input.buttons */
#define DSM_BTN_LEFT     0x01u
#define DSM_BTN_RIGHT    0x02u
#define DSM_BTN_MIDDLE   0x04u
#define DSM_BTN_BACK     0x08u
#define DSM_BTN_FORWARD  0x10u

/* Hat switch values for dsm_vmouse_gamepad_input.hat (HID POV, 45° steps).
   Centered is the HID null-state value 8 (logical range is 0..7). */
#define DSM_HAT_UP        0u
#define DSM_HAT_UP_RIGHT  1u
#define DSM_HAT_RIGHT     2u
#define DSM_HAT_DOWN_RIGHT 3u
#define DSM_HAT_DOWN      4u
#define DSM_HAT_DOWN_LEFT 5u
#define DSM_HAT_LEFT      6u
#define DSM_HAT_UP_LEFT   7u
#define DSM_HAT_CENTERED  8u

/* Axis center/rest values for the 0..65535 gamepad axes. */
#define DSM_GAMEPAD_AXIS_MIN 0u
#define DSM_GAMEPAD_AXIS_MID 32768u
#define DSM_GAMEPAD_AXIS_MAX 65535u

#pragma pack(push, 1)
typedef struct _DSM_VMOUSE_INPUT {
    /* Relative movement in HID units (the driver clamps each report to +-32767). */
    INT32 dx;
    INT32 dy;
    /* Absolute button state: a bit set = button held, clear = released. */
    UINT8 buttons;
    /* Wheel / horizontal wheel in WHEEL_DELTA units (typically +-120 per notch). */
    INT8  wheel;
    INT8  hwheel;
    /* Reserved, must be 0. */
    UINT8 flags;
} DSM_VMOUSE_INPUT, *PDSM_VMOUSE_INPUT;

/*
 * One absolute HID Game Pad report (Report ID 2):
 *   bytes 0      report id (2)
 *   bytes 1..2   buttons 1..16 (bit 0 = Button 1, little-endian)
 *   byte  3      low nibble: hat 0..7 or 8 = centered; high nibble: padding
 *   bytes 4..15  X, Y, Z, Rx, Ry, Rz as 6 little-endian 16-bit absolute axes
 *                (0..65535, center 32768)
 *
 * Legacy games using DirectInput or joyGetPosEx see a generic standard HID
 * game controller (6 axes, 16 buttons, one POV hat) instead of having to know
 * the DualSense protocol. The application maps physical controller state to
 * these fields; the driver writes them verbatim.
 */
typedef struct _DSM_VMOUSE_GAMEPAD_INPUT {
    UINT16 buttons;
    /* DSM_HAT_* (0..8); values above 8 are rejected with STATUS_INVALID_PARAMETER. */
    UINT8  hat;
    /* Reserved, must be 0. */
    UINT8  flags;
    UINT16 x;
    UINT16 y;
    UINT16 z;
    UINT16 rx;
    UINT16 ry;
    UINT16 rz;
} DSM_VMOUSE_GAMEPAD_INPUT, *PDSM_VMOUSE_GAMEPAD_INPUT;

/*
 * Force-feedback readback (ABI 3, IOCTL_DSM_VMOUSE_GET_FEEDBACK).
 * The driver decodes the HID PID output reports sent by legacy games through
 * DirectInput (Constant Force / Ramp Force -> strong motor, Periodic -> weak
 * motor, Device Gain, Effect Operation start/stop, Block Free) and reports the
 * resulting 0..255 motor strengths. Generic mode always reports zeroes.
 * `sequence` increments whenever strong/weak/active change so the app can
 * cheaply skip unchanged samples.
 */
typedef struct _DSM_VMOUSE_FEEDBACK {
    UINT8  strong;   /* 0..255: heavy / low-frequency motor (left) */
    UINT8  weak;     /* 0..255: light / high-frequency motor (right) */
    UINT8  active;   /* 1 when at least one effect is running */
    UINT8  flags;    /* reserved, 0 */
    UINT32 sequence; /* increments on change */
} DSM_VMOUSE_FEEDBACK, *PDSM_VMOUSE_FEEDBACK;
#pragma pack(pop)

#ifdef __cplusplus
}
#endif

#endif /* DSM_VMOUSE_IOCTL_H */
