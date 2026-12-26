/*
 * DualSense Mouse — optional virtual HID mouse + legacy gamepad driver
 * (UMDF 2 + Virtual HID Framework), ABI 3 / driver 1.2.0.
 *
 * Builds as a "User Mode Driver (UMDF 2)" project (Visual Studio 2022 + WDK)
 * or with the MinGW/WDF build script in driver/safe-zone/scripts; see
 * driver/README.md for the exact steps and signing requirements.
 *
 * What it does:
 *   - creates a root-enumerated UMDF device (ROOT\DSMVMOUSE, INF in the same
 *     folder) that exposes the device interface GUID_DEVINTERFACE_DSM_VMOUSE;
 *   - creates ONE Virtual HID Framework device with two top-level collections
 *     (Report IDs are unique per descriptor):
 *       * Mouse (Report ID 1): 5 buttons, 16-bit relative X/Y, 8-bit wheel +
 *         AC Pan;
 *       * Game Pad (Report ID 2), two selectable emulation modes:
 *           - Generic (ABI 2): 16 buttons, one POV hat, six 16-bit absolute
 *             axes (X, Y, Z, Rx, Ry, Rz); Windows enumerates it as a generic
 *             HID game controller (VID 1209 / PID 0001);
 *           - Logitech RumblePad 2 (ABI 3, default when the application asks
 *             for it): VID 046D / PID C218, Joystick TLC, 12 buttons, one POV
 *             hat, four 16-bit axes (X, Y, Z, Rz) and the canonical HID PID 1.0
 *             force-feedback block (output reports 0x11..0x1E, Create New
 *             Effect feature 0x11, canonical Block Load 0x12 / Pool 0x13 /
 *             State 0x14 feature reads).
 *             Old DirectInput8 games recognize the classic RumblePad 2 layout
 *             and can drive rumble effects through standard DirectInput force
 *             feedback; the driver decodes them and exposes the resulting
 *             motor strengths through IOCTL_DSM_VMOUSE_GET_FEEDBACK.
 *   - accepts seven IOCTLs from DualSenseMouse.exe (driver/dsm_vmouse_ioctl.h):
 *       IOCTL_DSM_VMOUSE_PING         -> returns DSM_VMOUSE_ABI_VERSION (3);
 *       IOCTL_DSM_VMOUSE_INPUT        -> submits one relative mouse report (ID 1);
 *       IOCTL_DSM_VMOUSE_GAMEPAD      -> submits one absolute gamepad report (ID 2);
 *       IOCTL_DSM_VMOUSE_RESET        -> releases all mouse buttons, centers the
 *                                        gamepad and stops force feedback;
 *       IOCTL_DSM_VMOUSE_SET_MODE     -> select gamepad emulation (generic /
 *                                        RumblePad 2), recreating the VHF device;
 *       IOCTL_DSM_VMOUSE_GET_MODE     -> read the current emulation mode;
 *       IOCTL_DSM_VMOUSE_GET_FEEDBACK -> read decoded game rumble strengths.
 *
 * The driver never touches the real mouse/gamepad, installs no hooks, reads no
 * memory and does nothing unless the application opens the interface and sends
 * IOCTLs. Without the application it is idle.
 *
 * Threading / lifetime:
 *   All access to VhfHandle, VhfIoTarget, Mode, StartError and the start/stop
 *   state is serialized by ctx->Lock (a WDF wait lock, PASSIVE_LEVEL only). The
 *   VHF handle is only deleted after it has been detached from the device
 *   context under the lock, so an IOCTL can never submit a report to a freed
 *   handle. The VHF start work item takes the same lock for its whole run and
 *   bails out if the device is already stopping, so it cannot create a VHF
 *   device after EvtDeviceReleaseHardware has completed.
 *   The force-feedback block state is shared between VHF async callbacks
 *   (which may run at DISPATCH_LEVEL) and the GET_FEEDBACK IOCTL; it is
 *   protected by the WDF spin lock ctx->FeedbackLock.
 */

#define WIN32_NO_STATUS
#include <windows.h>
#undef WIN32_NO_STATUS
#include <ntstatus.h>
#include <wdf.h>
#include <vhf.h>
#include <initguid.h>
#include "..\dsm_vmouse_ioctl.h"
#include "dsm_pid_descriptor.h"

#define DSM_VMOUSE_REPORT_ID 1u
#define DSM_VMOUSE_REPORT_BYTES 8u /* report id + buttons + X(2) + Y(2) + wheel + hwheel */
#define DSM_VMOUSE_GAMEPAD_REPORT_ID 2u
#define DSM_VMOUSE_GAMEPAD_REPORT_BYTES 16u /* id + buttons(2) + hat/pad + 6 axes(12) */
#define DSM_RUMBLEPAD_REPORT_BYTES 12u /* id + buttons(2) + hat/pad + 4 axes(8) */
#define DSM_VMOUSE_VID 0x1209u
#define DSM_VMOUSE_PID 0x0001u
#define DSM_RUMBLEPAD_VID 0x046Du
#define DSM_RUMBLEPAD_PID 0xC218u
#define DSM_VMOUSE_VER 0x0120u
#define DSM_RUMBLEPAD_VER 0x0100u

#define DSM_PID_MAX_BLOCKS 40u
#define DSM_PID_KIND_NONE 0u
#define DSM_PID_KIND_CONSTANT 1u
#define DSM_PID_KIND_RAMP 2u
#define DSM_PID_KIND_PERIODIC 3u
#define DSM_PID_KIND_CONDITION 4u

/* PID output report IDs (HID PID 1.0 canonical block, see dsm_pid_descriptor.h). */
#define DSM_PID_SET_EFFECT 0x11u
#define DSM_PID_SET_ENVELOPE 0x12u
#define DSM_PID_SET_CONDITION 0x13u
#define DSM_PID_SET_PERIODIC 0x14u
#define DSM_PID_SET_CONSTANT 0x15u
#define DSM_PID_SET_RAMP 0x16u
#define DSM_PID_SET_CUSTOM_FORCE 0x17u
#define DSM_PID_CUSTOM_FORCE_DATA 0x18u
#define DSM_PID_EFFECT_OPERATION 0x1Au
#define DSM_PID_BLOCK_FREE 0x1Bu
#define DSM_PID_DEVICE_CONTROL 0x1Cu
#define DSM_PID_DEVICE_GAIN 0x1Du
#define DSM_PID_CUSTOM_FORCE 0x1Eu
/* Feature reports. Only Create New Effect (0x11) is declared as a Feature item;
   pid.dll reads Block Load (0x12), Pool (0x13) and PID State (0x14) with
   HidD_GetFeature by their canonical report IDs. */
#define DSM_PID_CREATE_NEW_EFFECT 0x11u
#define DSM_PID_BLOCK_LOAD 0x12u
#define DSM_PID_POOL 0x13u
#define DSM_PID_STATE 0x14u
#define DSM_PID_FULL_SCALE 10000

/*
 * HID report descriptor, generic mode: two top-level collections.
 *
 * Mouse TLC (Report ID 1):
 *   byte 0: Report ID (1)
 *   byte 1: buttons 1..5 (bits 0..4), 3 padding bits
 *   bytes 2..3: X, signed 16-bit little-endian, relative
 *   bytes 4..5: Y, signed 16-bit little-endian, relative
 *   byte 6: wheel, signed 8-bit, relative
 *   byte 7: AC Pan (horizontal wheel), signed 8-bit, relative
 *
 * Game Pad TLC (Report ID 2):
 *   byte 0: Report ID (2)
 *   bytes 1..2: buttons 1..16, absolute (bit 0 = Button 1)
 *   byte 3: low nibble = hat switch 0..7 (null state 8 = centered),
 *           high nibble = 4-bit constant padding
 *   bytes 4..15: X, Y, Z, Rx, Ry, Rz, 16-bit absolute 0..65535 each
 *
 * Windows' HID class driver (mshidumdf + hidclass) splits the two TLCs into
 * two child HID collections: "HID-compliant mouse" and "HID-compliant game
 * controller". Splitting them lets old DirectInput/joyGetPosEx games see a
 * standard gamepad while the existing mouse path is unchanged.
 */
static const UCHAR g_DsmReportDescriptor[] = {
    0x05, 0x01,             /* Usage Page (Generic Desktop) */
    0x09, 0x02,             /* Usage (Mouse) */
    0xA1, 0x01,             /* Collection (Application) */
    0x85, DSM_VMOUSE_REPORT_ID,
    0x09, 0x01,             /*   Usage (Pointer) */
    0xA1, 0x00,             /*   Collection (Physical) */
    0x05, 0x09,             /*     Usage Page (Button) */
    0x19, 0x01,             /*     Usage Minimum (Button 1) */
    0x29, 0x05,             /*     Usage Maximum (Button 5) */
    0x15, 0x00,             /*     Logical Minimum (0) */
    0x25, 0x01,             /*     Logical Maximum (1) */
    0x75, 0x01,             /*     Report Size (1) */
    0x95, 0x05,             /*     Report Count (5) */
    0x81, 0x02,             /*     Input (Data, Variable, Absolute) */
    0x75, 0x03,             /*     Report Size (3) */
    0x95, 0x01,             /*     Report Count (1) */
    0x81, 0x01,             /*     Input (Constant) */
    0x05, 0x01,             /*     Usage Page (Generic Desktop) */
    0x09, 0x30,             /*     Usage (X) */
    0x09, 0x31,             /*     Usage (Y) */
    0x16, 0x01, 0x80,       /*     Logical Minimum (-32767) */
    0x26, 0xFF, 0x7F,       /*     Logical Maximum (32767) */
    0x75, 0x10,             /*     Report Size (16) */
    0x95, 0x02,             /*     Report Count (2) */
    0x81, 0x06,             /*     Input (Data, Variable, Relative) */
    0x09, 0x38,             /*     Usage (Wheel) */
    0x05, 0x0C,             /*     Usage Page (Consumer) */
    0x0A, 0x38, 0x02,       /*     Usage (AC Pan) */
    0x15, 0x81,             /*     Logical Minimum (-127) */
    0x25, 0x7F,             /*     Logical Maximum (127) */
    0x75, 0x08,             /*     Report Size (8) */
    0x95, 0x02,             /*     Report Count (2) */
    0x81, 0x06,             /*     Input (Data, Variable, Relative) */
    0xC0,                   /*   End Collection (Physical) */
    0xC0,                   /* End Collection (Application: Mouse) */

    /* ---- Top-level collection 2: standard Game Pad (Report ID 2) ---- */
    0x05, 0x01,             /* Usage Page (Generic Desktop) */
    0x09, 0x05,             /* Usage (Game Pad) */
    0xA1, 0x01,             /* Collection (Application) */
    0x85, DSM_VMOUSE_GAMEPAD_REPORT_ID,
    0x05, 0x09,             /*   Usage Page (Button) */
    0x19, 0x01,             /*   Usage Minimum (Button 1) */
    0x29, 0x10,             /*   Usage Maximum (Button 16) */
    0x15, 0x00,             /*   Logical Minimum (0) */
    0x25, 0x01,             /*   Logical Maximum (1) */
    0x75, 0x01,             /*   Report Size (1) */
    0x95, 0x10,             /*   Report Count (16) */
    0x81, 0x02,             /*   Input (Data, Variable, Absolute) */
    0x05, 0x01,             /*   Usage Page (Generic Desktop) */
    0x09, 0x39,             /*   Usage (Hat Switch) */
    0x15, 0x00,             /*   Logical Minimum (0) */
    0x25, 0x07,             /*   Logical Maximum (7) */
    0x35, 0x00,             /*   Physical Minimum (0) */
    0x46, 0x3B, 0x01,       /*   Physical Maximum (315) */
    0x65, 0x14,             /*   Unit (Eng Rot: Degrees) */
    0x75, 0x04,             /*   Report Size (4) */
    0x95, 0x01,             /*   Report Count (1) */
    0x81, 0x42,             /*   Input (Data, Variable, Absolute, Null State) */
    0x65, 0x00,             /*   Unit (None) */
    0x75, 0x04,             /*   Report Size (4) */
    0x95, 0x01,             /*   Report Count (1) */
    0x81, 0x03,             /*   Input (Constant, Variable, Absolute) padding */
    0x09, 0x30,             /*   Usage (X) */
    0x09, 0x31,             /*   Usage (Y) */
    0x09, 0x32,             /*   Usage (Z) */
    0x09, 0x33,             /*   Usage (Rx) */
    0x09, 0x34,             /*   Usage (Ry) */
    0x09, 0x35,             /*   Usage (Rz) */
    0x15, 0x00,             /*   Logical Minimum (0) */
    /* 65535 needs the 4-byte HID logical-maximum encoding: the 2-byte form
       0xFF 0xFF is read as signed -1 by the Windows HID parser, leaving the
       axes stuck with the buttons' previous logical maximum (1) and making
       DirectInput quantize every axis to 0/65535. */
    0x27, 0xFF, 0xFF, 0x00, 0x00, /* Logical Maximum (65535) */
    0x75, 0x10,             /*   Report Size (16) */
    0x95, 0x06,             /*   Report Count (6) */
    0x81, 0x02,             /*   Input (Data, Variable, Absolute) */
    0xC0                    /* End Collection (Application: Game Pad) */
};

/*
 * HID report descriptor, Logitech RumblePad 2 emulation mode (ABI 3):
 *   - the same mouse TLC (Report ID 1);
 *   - Joystick TLC modeled after the Logitech RumblePad 2 USB (VID 046D /
 *     PID C218; Usage Joystick 0x04 is required for DirectInput PID FFB):
 *     12 buttons, hat 0..7 (null 8), 4 absolute 16-bit axes X, Y, Z, Rz
 *     (left stick, right stick), Report ID 2;
 *   - nested PID logical collections with the standard force-feedback
 *     output/feature reports 0x51..0x5E (inside the Joystick TLC, as on real
 *     force-feedback gamepads, so DirectInput8 exposes FFB);
 *   - application collection end.
 *
 * RumblePad 2 input report (12 bytes, Report ID 2):
 *   byte 0: Report ID (2)
 *   bytes 1..2: buttons 1..12 (bit 0 = Button 1 = Y/Triangle, 1 = B/Circle,
 *               2 = A/Cross, 3 = X/Square, 4 = L1, 5 = R1, 6 = L2, 7 = R2,
 *               8 = Select/Create, 9 = Start/Options, 10 = L3, 11 = R3)
 *   byte 3: low nibble = hat 0..7 or 8 = centered, high nibble = padding
 *   bytes 4..5: X = left stick X
 *   bytes 6..7: Y = left stick Y
 *   bytes 8..9: Z = right stick X
 *   bytes 10..11: Rz = right stick Y
 */
/*
 * g_DsmRumblepadDescriptor (mouse TLC + RumblePad 2 Game Pad TLC with nested
 * PID collections) lives in dsm_pid_descriptor.h; see that file for the full
 * report layout.
 */

typedef struct _DSM_PID_BLOCK {
    UINT8  Used;
    UINT8  Active;
    UINT8  Kind;
    UINT8  LoopCount;
    UINT16 DurationMs;  /* 0 = infinite */
    UINT16 PeriodMs;
    INT16  Magnitude;
    INT16  RampStart;
    INT16  RampEnd;
    ULONGLONG StartMs;
} DSM_PID_BLOCK, *PDSM_PID_BLOCK;

typedef struct _DSM_DEVICE_CONTEXT {
    VHFHANDLE   VhfHandle;
    WDFIOTARGET VhfIoTarget;
    WDFWORKITEM StartWorkItem;
    NTSTATUS    StartError;
    WDFWAITLOCK Lock;
    WDFSPINLOCK FeedbackLock;
    BOOLEAN     Stopping;
    BOOLEAN     StartInProgress;
    ULONG       Mode;               /* DSM_GAMEPAD_MODE_* */
    UINT8       LastBlock;          /* last block index assigned by Create New Effect */
    UINT8       DeviceGain;         /* 0..255 */
    UINT8       ActuatorsEnabled;
    UINT8       Paused;
    UINT8       LastStrong;
    UINT8       LastWeak;
    UINT8       LastActive;
    UINT32      FeedbackSequence;
    ULONG       LastStartStage;     /* diagnostics: last VHF start step reached */
    DSM_PID_BLOCK Blocks[DSM_PID_MAX_BLOCKS + 1];
} DSM_DEVICE_CONTEXT, *PDSM_DEVICE_CONTEXT;

WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(DSM_DEVICE_CONTEXT, DsmGetDeviceContext)

EVT_WDF_DRIVER_DEVICE_ADD          DsmEvtDeviceAdd;
EVT_WDF_DEVICE_D0_ENTRY            DsmEvtD0Entry;
EVT_WDF_DEVICE_RELEASE_HARDWARE    DsmEvtReleaseHardware;
EVT_WDF_WORKITEM                   DsmEvtStartWorkItem;
EVT_WDF_IO_QUEUE_IO_DEVICE_CONTROL DsmEvtIoDeviceControl;
EVT_VHF_ASYNC_OPERATION            DsmEvtVhfGetFeature;
EVT_VHF_ASYNC_OPERATION            DsmEvtVhfSetFeature;
EVT_VHF_ASYNC_OPERATION            DsmEvtVhfWriteReport;

/* ------------------------------------------------------------------------- */
/* Small helpers                                                              */
/* ------------------------------------------------------------------------- */

static UINT16 DsmGetU16(const UCHAR *p) { return (UINT16)(p[0] | ((UINT16)p[1] << 8)); }
static INT16 DsmGetI16(const UCHAR *p) { return (INT16)DsmGetU16(p); }

static UINT8 DsmKindFromType(UINT8 t)
{
    switch (t) {
    case 1: case 0x26: return DSM_PID_KIND_CONSTANT;   /* ET Constant Force */
    case 2: case 0x27: return DSM_PID_KIND_RAMP;       /* ET Ramp */
    case 3: case 4: case 5: case 6: case 7:             /* ET Square/Sine/Triangle/SawUp/SawDown */
    case 0x30: case 0x31: case 0x32: case 0x33: case 0x34:
        return DSM_PID_KIND_PERIODIC;
    case 8: case 9: case 10: case 11:                   /* ET Spring/Damper/Inertia/Friction */
    case 0x40: case 0x41: case 0x42: case 0x43:
        return DSM_PID_KIND_CONDITION;
    default: return DSM_PID_KIND_NONE;                  /* 12 = custom force data */
    }
}

static ULONG DsmAbsI32(INT32 v) { return (ULONG)(v < 0 ? -v : v); }

/* Reset force-feedback blocks; caller holds ctx->FeedbackLock or ctx->Lock
   before the VHF callbacks can run. */
static VOID DsmResetFeedbackLocked(PDSM_DEVICE_CONTEXT ctx)
{
    RtlZeroMemory(ctx->Blocks, sizeof(ctx->Blocks));
    ctx->LastBlock = 0;
    ctx->DeviceGain = 255;
    ctx->ActuatorsEnabled = 1;
    ctx->Paused = 0;
    ctx->LastStrong = 0;
    ctx->LastWeak = 0;
    ctx->LastActive = 0;
    ctx->FeedbackSequence = 0;
}

static VOID DsmZeroBlock(PDSM_PID_BLOCK b, UINT8 kind)
{
    RtlZeroMemory(b, sizeof(*b));
    b->Used = 1;
    b->Kind = kind;
}

/* ------------------------------------------------------------------------- */
/* PID report decoding (callbacks run at <= DISPATCH_LEVEL)                   */
/* ------------------------------------------------------------------------- */

static VOID DsmCreateEffect(PDSM_DEVICE_CONTEXT ctx, const UCHAR *buf, ULONG len, UCHAR report_id)
{
    UINT8 type = 0;
    UINT8 kind;
    UINT32 i, chosen = 0;

    if (len >= 2 && buf[0] == report_id) type = buf[1];
    else if (len >= 1) type = buf[0];
    kind = DsmKindFromType(type);

    WdfSpinLockAcquire(ctx->FeedbackLock);
    for (i = 1; i <= DSM_PID_MAX_BLOCKS; i++) {
        UINT32 idx = ((ctx->LastBlock + i - 1) % DSM_PID_MAX_BLOCKS) + 1;
        if (!ctx->Blocks[idx].Used) {
            chosen = idx;
            break;
        }
    }
    if (chosen == 0) {
        /* All blocks busy: recycle the next index (the host normally frees
           blocks via Block Free, this keeps a buggy host from deadlocking). */
        chosen = (ctx->LastBlock % DSM_PID_MAX_BLOCKS) + 1;
    }
    DsmZeroBlock(&ctx->Blocks[chosen], kind);
    ctx->LastBlock = (UINT8)chosen;
    WdfSpinLockRelease(ctx->FeedbackLock);
}

static VOID DsmHandlePidOutput(PDSM_DEVICE_CONTEXT ctx, const UCHAR *r, ULONG len)
{
    UINT8 id;
    ULONGLONG now;

    if (len == 0) return;
    id = r[0];
    now = GetTickCount64();

    WdfSpinLockAcquire(ctx->FeedbackLock);
    switch (id) {
    case DSM_PID_DEVICE_CONTROL:
        if (len >= 2) {
            switch (r[1]) {
            case 1: /* Enable Actuators */
                ctx->ActuatorsEnabled = 1;
                break;
            case 2: /* Disable Actuators */
                ctx->ActuatorsEnabled = 0;
                break;
            case 3: /* Stop All Effects */
                for (ULONG i = 1; i <= DSM_PID_MAX_BLOCKS; i++) ctx->Blocks[i].Active = 0;
                break;
            case 4: /* Device Reset */
                DsmResetFeedbackLocked(ctx);
                break;
            case 5: /* Device Pause */
                ctx->Paused = 1;
                break;
            case 6: /* Device Continue */
                ctx->Paused = 0;
                break;
            default:
                break;
            }
        }
        break;

    case DSM_PID_SET_EFFECT:
        /* r[1] EBI, r[2] effect type (array index 1..12), r[3..4] duration. */
        if (len >= 12) {
            UINT8 block = r[1];
            if (block >= 1 && block <= DSM_PID_MAX_BLOCKS) {
                PDSM_PID_BLOCK b = &ctx->Blocks[block];
                UINT8 kind = DsmKindFromType(r[2]);
                UINT16 dur = DsmGetU16(r + 3);
                if (!b->Used) DsmZeroBlock(b, kind);
                if (kind != DSM_PID_KIND_NONE) b->Kind = kind;
                b->DurationMs = (dur == 0xFFFFu) ? 0 : dur;
            }
        }
        break;

    case DSM_PID_SET_CONDITION:
        if (len >= 3) {
            UINT8 block = r[1];
            if (block >= 1 && block <= DSM_PID_MAX_BLOCKS) {
                PDSM_PID_BLOCK b = &ctx->Blocks[block];
                if (!b->Used) DsmZeroBlock(b, DSM_PID_KIND_CONDITION);
                if (b->Kind == DSM_PID_KIND_NONE) b->Kind = DSM_PID_KIND_CONDITION;
            }
        }
        break;

    case DSM_PID_SET_CONSTANT:
        /* r[1] EBI, r[2..3] magnitude (-10000..10000). */
        if (len >= 4) {
            UINT8 block = r[1];
            if (block >= 1 && block <= DSM_PID_MAX_BLOCKS) {
                PDSM_PID_BLOCK b = &ctx->Blocks[block];
                if (!b->Used) DsmZeroBlock(b, DSM_PID_KIND_CONSTANT);
                b->Magnitude = DsmGetI16(r + 2);
            }
        }
        break;

    case DSM_PID_SET_RAMP:
        /* r[1] EBI, r[2..3] ramp start, r[4..5] ramp end (-10000..10000). */
        if (len >= 6) {
            UINT8 block = r[1];
            if (block >= 1 && block <= DSM_PID_MAX_BLOCKS) {
                PDSM_PID_BLOCK b = &ctx->Blocks[block];
                if (!b->Used) DsmZeroBlock(b, DSM_PID_KIND_RAMP);
                b->RampStart = DsmGetI16(r + 2);
                b->RampEnd = DsmGetI16(r + 4);
            }
        }
        break;

    case DSM_PID_SET_PERIODIC:
        /* r[1] EBI, r[2..3] magnitude (0..10000), r[4..5] offset,
           r[6..7] phase, r[8..11] period (ms, 32-bit). */
        if (len >= 12) {
            UINT8 block = r[1];
            if (block >= 1 && block <= DSM_PID_MAX_BLOCKS) {
                PDSM_PID_BLOCK b = &ctx->Blocks[block];
                UINT32 period;
                if (!b->Used) DsmZeroBlock(b, DSM_PID_KIND_PERIODIC);
                b->Magnitude = DsmGetI16(r + 2);
                period = (UINT32)DsmGetU16(r + 8) | ((UINT32)DsmGetU16(r + 10) << 16);
                b->PeriodMs = (UINT16)(period > 0xFFFFu ? 0xFFFFu : period);
            }
        }
        break;

    case DSM_PID_DEVICE_GAIN:
        if (len >= 2) ctx->DeviceGain = r[1];
        break;

    case DSM_PID_EFFECT_OPERATION:
        /* r[1] EBI, r[2] operation (1 Start, 2 Start Solo, 3 Stop), r[3] loop count. */
        if (len >= 4) {
            UINT8 block = r[1];
            UINT8 op = r[2];
            if (block >= 1 && block <= DSM_PID_MAX_BLOCKS) {
                PDSM_PID_BLOCK b = &ctx->Blocks[block];
                if (op == 1 || op == 2) { /* Start / Start Solo */
                    if (op == 2) {
                        for (ULONG i = 1; i <= DSM_PID_MAX_BLOCKS; i++) {
                            if (i != block) ctx->Blocks[i].Active = 0;
                        }
                    }
                    b->Active = 1;
                    b->LoopCount = r[3];
                    b->StartMs = now;
                } else if (op == 3) { /* Stop */
                    b->Active = 0;
                }
            }
        }
        break;

    case DSM_PID_BLOCK_FREE:
        if (len >= 2) {
            UINT8 block = r[1];
            if (block >= 1 && block <= DSM_PID_MAX_BLOCKS) {
                RtlZeroMemory(&ctx->Blocks[block], sizeof(DSM_PID_BLOCK));
            }
        }
        break;

    default:
        /* Set Envelope / custom force / unknown output reports are ignored. */
        break;
    }
    WdfSpinLockRelease(ctx->FeedbackLock);
}

/* Recompute the current motor strengths; caller holds ctx->FeedbackLock. */
static VOID DsmComputeFeedbackLocked(PDSM_DEVICE_CONTEXT ctx, ULONGLONG now,
                                     UINT8 *strong, UINT8 *weak, UINT8 *active)
{
    UINT32 s = 0, w = 0;
    UINT8 act = 0;

    if (ctx->ActuatorsEnabled && !ctx->Paused) {
        for (ULONG i = 1; i <= DSM_PID_MAX_BLOCKS; i++) {
            PDSM_PID_BLOCK b = &ctx->Blocks[i];
            ULONG v;
            if (!b->Used || !b->Active) continue;
            if (b->DurationMs > 0) {
                ULONGLONG loops = b->LoopCount > 1 ? b->LoopCount : 1;
                ULONGLONG total = (ULONGLONG)b->DurationMs * loops;
                if (now >= b->StartMs && now - b->StartMs >= total) {
                    b->Active = 0;
                    continue;
                }
            }
            if (b->Kind == DSM_PID_KIND_CONSTANT) {
                v = (DsmAbsI32(b->Magnitude) * 255u + (DSM_PID_FULL_SCALE / 2)) / DSM_PID_FULL_SCALE;
                if (v > 255u) v = 255u;
                if (v > s) s = v;
                act = 1;
            } else if (b->Kind == DSM_PID_KIND_RAMP) {
                INT32 e = b->RampEnd;
                if (e < 0) e = -e;
                v = ((ULONG)e * 255u + (DSM_PID_FULL_SCALE / 2)) / DSM_PID_FULL_SCALE;
                if (v > 255u) v = 255u;
                if (v > s) s = v;
                act = 1;
            } else if (b->Kind == DSM_PID_KIND_PERIODIC) {
                v = (DsmAbsI32(b->Magnitude) * 255u + (DSM_PID_FULL_SCALE / 2)) / DSM_PID_FULL_SCALE;
                if (v > 255u) v = 255u;
                if (v > w) w = v;
                act = 1;
            }
            /* Condition effects (spring/damper/friction/inertia) are
               deliberately not mapped to continuous motor vibration: games
               create them for stick resistance/autocenter and a constant
               rumble would be wrong. */
        }
        if (ctx->DeviceGain < 255u) {
            s = (s * ctx->DeviceGain) / 255u;
            w = (w * ctx->DeviceGain) / 255u;
        }
        if (s > 255u) s = 255u;
        if (w > 255u) w = 255u;
        if (s == 0 && w == 0) act = 0;
    }

    *strong = (UINT8)s;
    *weak = (UINT8)w;
    *active = act;
    if (ctx->LastStrong != *strong || ctx->LastWeak != *weak || ctx->LastActive != act) {
        ctx->LastStrong = *strong;
        ctx->LastWeak = *weak;
        ctx->LastActive = act;
        ctx->FeedbackSequence++;
    }
}

static VOID DsmGetFeedback(PDSM_DEVICE_CONTEXT ctx, PDSM_VMOUSE_FEEDBACK out)
{
    UINT8 strong = 0, weak = 0, active = 0;
    ULONGLONG now = GetTickCount64();

    WdfSpinLockAcquire(ctx->FeedbackLock);
    DsmComputeFeedbackLocked(ctx, now, &strong, &weak, &active);
    out->strong = strong;
    out->weak = weak;
    out->active = active;
    out->flags = 0;
    out->sequence = ctx->FeedbackSequence;
    WdfSpinLockRelease(ctx->FeedbackLock);
}

/* VHF feature / output callbacks. HidTransferPacket buffers include the
   report ID in byte 0 for numbered reports; the code also tolerates a
   payload-only buffer by checking byte 0 / packet->reportId. */
VOID DsmEvtVhfSetFeature(PVOID VhfClientContext, VHFOPERATIONHANDLE VhfOperationHandle,
                         PVOID VhfOperationContext, PHID_XFER_PACKET Packet)
{
    PDSM_DEVICE_CONTEXT ctx = (PDSM_DEVICE_CONTEXT)VhfClientContext;
    NTSTATUS status = STATUS_SUCCESS;
    UNREFERENCED_PARAMETER(VhfOperationContext);

    if (ctx == NULL || Packet == NULL || Packet->reportBuffer == NULL || Packet->reportBufferLen == 0) {
        VhfAsyncOperationComplete(VhfOperationHandle, STATUS_INVALID_PARAMETER);
        return;
    }
    if (Packet->reportId == DSM_PID_CREATE_NEW_EFFECT || Packet->reportBuffer[0] == DSM_PID_CREATE_NEW_EFFECT) {
        DsmCreateEffect(ctx, Packet->reportBuffer, Packet->reportBufferLen, DSM_PID_CREATE_NEW_EFFECT);
    }
    VhfAsyncOperationComplete(VhfOperationHandle, status);
}

VOID DsmEvtVhfGetFeature(PVOID VhfClientContext, VHFOPERATIONHANDLE VhfOperationHandle,
                         PVOID VhfOperationContext, PHID_XFER_PACKET Packet)
{
    PDSM_DEVICE_CONTEXT ctx = (PDSM_DEVICE_CONTEXT)VhfClientContext;
    UCHAR id;
    ULONG len;
    PUCHAR buf;
    NTSTATUS status = STATUS_SUCCESS;
    UNREFERENCED_PARAMETER(VhfOperationContext);

    if (ctx == NULL || Packet == NULL || Packet->reportBuffer == NULL || Packet->reportBufferLen == 0) {
        VhfAsyncOperationComplete(VhfOperationHandle, STATUS_INVALID_PARAMETER);
        return;
    }
    buf = Packet->reportBuffer;
    len = Packet->reportBufferLen;
    id = Packet->reportId;
    if (id == 0) id = buf[0];

    switch (id) {
    case DSM_PID_BLOCK_LOAD: {
        UINT8 block;
        if (len < 5) { status = STATUS_BUFFER_TOO_SMALL; break; }
        WdfSpinLockAcquire(ctx->FeedbackLock);
        block = ctx->LastBlock;
        WdfSpinLockRelease(ctx->FeedbackLock);
        buf[0] = DSM_PID_BLOCK_LOAD;
        buf[1] = block;
        buf[2] = 1;          /* Block Load Success */
        buf[3] = 0xFF;       /* RAM Pool Available = 0xFFFF */
        buf[4] = 0xFF;
        break;
    }
    case DSM_PID_POOL:
        if (len < 5) { status = STATUS_BUFFER_TOO_SMALL; break; }
        buf[0] = DSM_PID_POOL;
        buf[1] = 0xFF;       /* RAM Pool Size = 0xFFFF */
        buf[2] = 0xFF;
        buf[3] = (UCHAR)DSM_PID_MAX_BLOCKS;
        buf[4] = 0x01;       /* Device Managed Pool */
        break;
    case DSM_PID_STATE: {
        UINT8 flags = 0;
        UINT8 playing = 0;
        if (len < 3) { status = STATUS_BUFFER_TOO_SMALL; break; }
        WdfSpinLockAcquire(ctx->FeedbackLock);
        if (ctx->Paused) flags |= 0x01;              /* Device Paused */
        if (ctx->ActuatorsEnabled) flags |= 0x02;    /* Actuators Enabled */
        flags |= 0x10;                               /* Actuator Power */
        for (ULONG i = 1; i <= DSM_PID_MAX_BLOCKS; i++) {
            if (ctx->Blocks[i].Used && ctx->Blocks[i].Active) {
                flags |= 0x20;                       /* Effect Playing */
                playing = (UINT8)i;
                break;
            }
        }
        WdfSpinLockRelease(ctx->FeedbackLock);
        buf[0] = DSM_PID_STATE;
        buf[1] = playing;    /* Effect Block Index (most recent playing) */
        buf[2] = flags;
        if (len > 3) RtlZeroMemory(buf + 3, len - 3);
        break;
    }
    default:
        RtlZeroMemory(buf, len);
        if (len > 0) buf[0] = id;
        break;
    }
    VhfAsyncOperationComplete(VhfOperationHandle, status);
}

VOID DsmEvtVhfWriteReport(PVOID VhfClientContext, VHFOPERATIONHANDLE VhfOperationHandle,
                          PVOID VhfOperationContext, PHID_XFER_PACKET Packet)
{
    PDSM_DEVICE_CONTEXT ctx = (PDSM_DEVICE_CONTEXT)VhfClientContext;
    UNREFERENCED_PARAMETER(VhfOperationContext);

    if (ctx == NULL || Packet == NULL || Packet->reportBuffer == NULL || Packet->reportBufferLen == 0) {
        VhfAsyncOperationComplete(VhfOperationHandle, STATUS_INVALID_PARAMETER);
        return;
    }
    DsmHandlePidOutput(ctx, Packet->reportBuffer, Packet->reportBufferLen);
    VhfAsyncOperationComplete(VhfOperationHandle, STATUS_SUCCESS);
}

/* ------------------------------------------------------------------------- */
/* Driver / device setup                                                      */
/* ------------------------------------------------------------------------- */

NTSTATUS DriverEntry(_In_ PDRIVER_OBJECT DriverObject, _In_ PUNICODE_STRING RegistryPath)
{
    WDF_DRIVER_CONFIG config;
    WDF_DRIVER_CONFIG_INIT(&config, DsmEvtDeviceAdd);
    return WdfDriverCreate(DriverObject, RegistryPath, WDF_NO_OBJECT_ATTRIBUTES, &config,
                           WDF_NO_HANDLE);
}

NTSTATUS DsmEvtDeviceAdd(_In_ WDFDRIVER Driver, _Inout_ PWDFDEVICE_INIT DeviceInit)
{
    WDF_PNPPOWER_EVENT_CALLBACKS pnp;
    WDF_OBJECT_ATTRIBUTES attrs;
    WDF_WORKITEM_CONFIG wiConfig;
    WDF_OBJECT_ATTRIBUTES wiAttrs;
    WDF_IO_QUEUE_CONFIG queueConfig;
    WDFDEVICE device;
    PDSM_DEVICE_CONTEXT ctx;
    NTSTATUS status;

    UNREFERENCED_PARAMETER(Driver);

    WDF_PNPPOWER_EVENT_CALLBACKS_INIT(&pnp);
    pnp.EvtDeviceD0Entry = DsmEvtD0Entry;
    pnp.EvtDeviceReleaseHardware = DsmEvtReleaseHardware;
    WdfDeviceInitSetPnpPowerEventCallbacks(DeviceInit, &pnp);

    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attrs, DSM_DEVICE_CONTEXT);
    status = WdfDeviceCreate(&DeviceInit, &attrs, &device);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    ctx = DsmGetDeviceContext(device);
    ctx->VhfHandle = NULL;
    ctx->VhfIoTarget = NULL;
    ctx->StartWorkItem = NULL;
    ctx->StartError = STATUS_DEVICE_NOT_READY;
    ctx->Stopping = FALSE;
    ctx->StartInProgress = FALSE;
    ctx->Mode = DSM_GAMEPAD_MODE_GENERIC;
    ctx->LastStartStage = 0;
    DsmResetFeedbackLocked(ctx);

    /* Serializes VHF handle lifetime, the start work item, mode switches and
       IOCTL submits. */
    status = WdfWaitLockCreate(WDF_NO_OBJECT_ATTRIBUTES, &ctx->Lock);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    /* Protects PID effect blocks shared with VHF async callbacks. */
    status = WdfSpinLockCreate(WDF_NO_OBJECT_ATTRIBUTES, &ctx->FeedbackLock);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    /* Device interface used by DualSenseMouse.exe (CreateFile + DeviceIoControl).
       The INF's DDInstall.HW section restricts the device ACL to
       SYSTEM/Administrators/Interactive Users ("Security" REG_SZ). */
    status = WdfDeviceCreateDeviceInterface(device, &GUID_DEVINTERFACE_DSM_VMOUSE, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    /* VhfCreate must be called at PASSIVE_LEVEL. The work item is enqueued on
       the first D0 entry; it is serialized with release/IOCTL via ctx->Lock. */
    WDF_WORKITEM_CONFIG_INIT(&wiConfig, DsmEvtStartWorkItem);
    WDF_OBJECT_ATTRIBUTES_INIT(&wiAttrs);
    wiAttrs.ParentObject = device;
    status = WdfWorkItemCreate(&wiConfig, &wiAttrs, &ctx->StartWorkItem);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    WDF_IO_QUEUE_CONFIG_INIT_DEFAULT_QUEUE(&queueConfig, WdfIoQueueDispatchParallel);
    queueConfig.EvtIoDeviceControl = DsmEvtIoDeviceControl;
    return WdfIoQueueCreate(device, &queueConfig, WDF_NO_OBJECT_ATTRIBUTES, WDF_NO_HANDLE);
}

NTSTATUS DsmEvtD0Entry(_In_ WDFDEVICE Device, _In_ WDF_POWER_DEVICE_STATE PreviousState)
{
    PDSM_DEVICE_CONTEXT ctx = DsmGetDeviceContext(Device);
    BOOLEAN enqueue = FALSE;

    UNREFERENCED_PARAMETER(PreviousState);

    WdfWaitLockAcquire(ctx->Lock, NULL);
    ctx->Stopping = FALSE;
    if (ctx->VhfHandle == NULL && !ctx->StartInProgress) {
        ctx->StartInProgress = TRUE;
        enqueue = TRUE;
    }
    WdfWaitLockRelease(ctx->Lock);

    if (enqueue && ctx->StartWorkItem != NULL) {
        WdfWorkItemEnqueue(ctx->StartWorkItem);
    }
    return STATUS_SUCCESS;
}

/*
 * Create and start the VHF virtual device for `mode`. Called with ctx->Lock
 * held at PASSIVE_LEVEL. On success the handles are stored in ctx; on failure
 * ctx->StartError is set and the temporary objects are released.
 */
static NTSTATUS DsmStartVhfLocked(PDSM_DEVICE_CONTEXT ctx, WDFDEVICE device, ULONG mode)
{
    WDF_OBJECT_ATTRIBUTES targetAttrs;
    WDF_IO_TARGET_OPEN_PARAMS openParams;
    WDFIOTARGET ioTarget = NULL;
    BOOLEAN targetOpened = FALSE;
    HANDLE fileHandle;
    VHF_CONFIG vhfConfig;
    VHFHANDLE vhfHandle = NULL;
    NTSTATUS status;
    BOOLEAN rumblepad = (mode == DSM_GAMEPAD_MODE_RUMBLEPAD2);
    ULONG stage = 1;

    WDF_OBJECT_ATTRIBUTES_INIT(&targetAttrs);
    targetAttrs.ParentObject = device;
    status = WdfIoTargetCreate(device, &targetAttrs, &ioTarget);
    if (!NT_SUCCESS(status)) goto Exit;

    stage = 2;
    WDF_IO_TARGET_OPEN_PARAMS_INIT_OPEN_BY_FILE(&openParams, NULL);
    status = WdfIoTargetOpen(ioTarget, &openParams);
    if (!NT_SUCCESS(status)) goto Exit;
    targetOpened = TRUE;

    stage = 3;
    fileHandle = WdfIoTargetWdmGetTargetFileHandle(ioTarget);
    if (fileHandle == NULL || fileHandle == INVALID_HANDLE_VALUE) {
        status = STATUS_INVALID_HANDLE;
        goto Exit;
    }

    /* UMDF 2 form of VHF_CONFIG_INIT: file handle + report descriptor. */
    stage = 4;
    if (rumblepad) {
        VHF_CONFIG_INIT(&vhfConfig, fileHandle, (USHORT)sizeof(g_DsmRumblepadDescriptor),
                        (PUCHAR)g_DsmRumblepadDescriptor);
        vhfConfig.VendorID = DSM_RUMBLEPAD_VID;
        vhfConfig.ProductID = DSM_RUMBLEPAD_PID;
        vhfConfig.VersionNumber = DSM_RUMBLEPAD_VER;
    } else {
        VHF_CONFIG_INIT(&vhfConfig, fileHandle, (USHORT)sizeof(g_DsmReportDescriptor),
                        (PUCHAR)g_DsmReportDescriptor);
        vhfConfig.VendorID = DSM_VMOUSE_VID;
        vhfConfig.ProductID = DSM_VMOUSE_PID;
        vhfConfig.VersionNumber = DSM_VMOUSE_VER;
    }
    vhfConfig.VhfClientContext = ctx;
    vhfConfig.EvtVhfAsyncOperationGetFeature = DsmEvtVhfGetFeature;
    vhfConfig.EvtVhfAsyncOperationSetFeature = DsmEvtVhfSetFeature;
    vhfConfig.EvtVhfAsyncOperationWriteReport = DsmEvtVhfWriteReport;

    stage = 5;
    status = VhfCreate(&vhfConfig, &vhfHandle);
    if (!NT_SUCCESS(status)) goto Exit;
    stage = 6;
    status = VhfStart(vhfHandle);
    if (!NT_SUCCESS(status)) goto Exit;
    stage = 7;

    ctx->VhfIoTarget = ioTarget;
    ctx->VhfHandle = vhfHandle;
    ctx->Mode = mode;
    RtlZeroMemory(ctx->Blocks, sizeof(ctx->Blocks)); /* safe: no callbacks yet */
    ctx->LastBlock = 0;
    ctx->DeviceGain = 255;
    ctx->ActuatorsEnabled = 1;
    ctx->Paused = 0;
    ctx->LastStrong = 0;
    ctx->LastWeak = 0;
    ctx->LastActive = 0;
    ctx->FeedbackSequence = 0;
    ioTarget = NULL;   /* owned by ctx now */
    vhfHandle = NULL;

Exit:
    if (vhfHandle != NULL) {
        VhfDelete(vhfHandle, TRUE);
    }
    if (ioTarget != NULL) {
        if (targetOpened) {
            WdfIoTargetClose(ioTarget);
        }
        WdfObjectDelete(ioTarget);
    }
    ctx->StartError = status;
    ctx->LastStartStage = stage;
    return status;
}

VOID DsmEvtStartWorkItem(_In_ WDFWORKITEM WorkItem)
{
    WDFDEVICE device = (WDFDEVICE)WdfWorkItemGetParentObject(WorkItem);
    PDSM_DEVICE_CONTEXT ctx = DsmGetDeviceContext(device);

    /* Hold the lifecycle lock for the whole start sequence. ReleaseHardware
       takes the same lock before it detaches/deletes handles, so either the
       work item completes first (then ReleaseHardware deletes the handle) or
       ReleaseHardware sets Stopping first (then the check below bails out). */
    WdfWaitLockAcquire(ctx->Lock, NULL);

    if (ctx->Stopping || ctx->VhfHandle != NULL) {
        ctx->StartInProgress = FALSE;
        WdfWaitLockRelease(ctx->Lock);
        return;
    }

    (void)DsmStartVhfLocked(ctx, device, ctx->Mode);
    ctx->StartInProgress = FALSE;
    WdfWaitLockRelease(ctx->Lock);
}

/*
 * Switch the gamepad emulation mode. The old VHF device is detached under the
 * lock (so no IOCTL can submit to it), the new one is created, then the old
 * handle/target are deleted outside the lock (VhfDelete(Wait=TRUE) may block
 * while the HID stack tears the old child device down).
 */
static NTSTATUS DsmSwitchMode(PDSM_DEVICE_CONTEXT ctx, WDFDEVICE device, ULONG mode)
{
    VHFHANDLE oldHandle;
    WDFIOTARGET oldTarget;
    NTSTATUS status = STATUS_SUCCESS;

    if (mode != DSM_GAMEPAD_MODE_GENERIC && mode != DSM_GAMEPAD_MODE_RUMBLEPAD2) {
        return STATUS_INVALID_PARAMETER;
    }

    WdfWaitLockAcquire(ctx->Lock, NULL);
    if (ctx->Stopping) {
        WdfWaitLockRelease(ctx->Lock);
        return STATUS_DEVICE_NOT_READY;
    }
    if (ctx->VhfHandle != NULL && ctx->Mode == mode) {
        WdfWaitLockRelease(ctx->Lock);
        return STATUS_SUCCESS;
    }
    /* VHF allows a single virtual HID device per driver device: fully tear
       down the old handle before calling VhfCreate again. VhfDelete(Wait=TRUE)
       and WdfIoTargetClose run at PASSIVE_LEVEL; holding ctx->Lock keeps all
       IOCTL submits out while no handle is installed (they get
       STATUS_DEVICE_NOT_READY for the few milliseconds of the switch). */
    oldHandle = ctx->VhfHandle;
    oldTarget = ctx->VhfIoTarget;
    ctx->VhfHandle = NULL;
    ctx->VhfIoTarget = NULL;
    if (oldHandle != NULL) {
        VhfDelete(oldHandle, TRUE);
    }
    if (oldTarget != NULL) {
        WdfIoTargetClose(oldTarget);
        WdfObjectDelete(oldTarget);
    }

    status = DsmStartVhfLocked(ctx, device, mode);
    if (!NT_SUCCESS(status)) {
        /* Creation failed: restore the previous VHF device when possible. */
        ULONG firstStage = ctx->LastStartStage;
        ULONG prevMode = (mode == DSM_GAMEPAD_MODE_GENERIC)
                             ? DSM_GAMEPAD_MODE_RUMBLEPAD2
                             : DSM_GAMEPAD_MODE_GENERIC;
        (void)DsmStartVhfLocked(ctx, device, prevMode);
        ctx->LastStartStage = firstStage;
    }
    WdfWaitLockRelease(ctx->Lock);
    return status;
}

NTSTATUS DsmEvtReleaseHardware(_In_ WDFDEVICE Device, _In_ WDFCMRESLIST ResourcesTranslated)
{
    PDSM_DEVICE_CONTEXT ctx = DsmGetDeviceContext(Device);
    VHFHANDLE vhfHandle;
    WDFIOTARGET ioTarget;

    UNREFERENCED_PARAMETER(ResourcesTranslated);

    /* Detach handles under the lock. Any in-flight IOCTL submit holds the same
       lock and finishes before this section; after the handles are cleared no
       new submit can reach VHF. A queued start work item will observe
       Stopping == TRUE when it runs and exit without creating anything. */
    WdfWaitLockAcquire(ctx->Lock, NULL);
    ctx->Stopping = TRUE;
    vhfHandle = ctx->VhfHandle;
    ioTarget = ctx->VhfIoTarget;
    ctx->VhfHandle = NULL;
    ctx->VhfIoTarget = NULL;
    ctx->StartError = STATUS_DEVICE_NOT_READY;
    WdfWaitLockRelease(ctx->Lock);

    /* VhfDelete(Wait=TRUE) requires PASSIVE_LEVEL, as does this callback. */
    if (vhfHandle != NULL) {
        VhfDelete(vhfHandle, TRUE);
    }
    if (ioTarget != NULL) {
        WdfIoTargetClose(ioTarget);
        WdfObjectDelete(ioTarget);
    }
    return STATUS_SUCCESS;
}

/* ------------------------------------------------------------------------- */
/* Input report builders                                                      */
/* ------------------------------------------------------------------------- */

/* Build the 8-byte HID mouse input report from the 12-byte user-mode struct. */
static VOID DsmBuildReport(_In_ const DSM_VMOUSE_INPUT *in, _Out_writes_(DSM_VMOUSE_REPORT_BYTES) UCHAR *report)
{
    INT16 dx = 0;
    INT16 dy = 0;
    UCHAR buttons;
    INT8 wheel = 0;
    INT8 hwheel = 0;

    if (in->dx > 32767) dx = 32767;
    else if (in->dx < -32767) dx = -32767;
    else dx = (INT16)in->dx;

    if (in->dy > 32767) dy = 32767;
    else if (in->dy < -32767) dy = -32767;
    else dy = (INT16)in->dy;

    buttons = (UCHAR)(in->buttons & 0x1Fu);
    if (in->wheel > 120) wheel = 120;
    else if (in->wheel < -120) wheel = -120;
    else wheel = in->wheel;
    if (in->hwheel > 120) hwheel = 120;
    else if (in->hwheel < -120) hwheel = -120;
    else hwheel = in->hwheel;

    report[0] = (UCHAR)DSM_VMOUSE_REPORT_ID;
    report[1] = buttons;
    report[2] = (UCHAR)(dx & 0xFF);
    report[3] = (UCHAR)((dx >> 8) & 0xFF);
    report[4] = (UCHAR)(dy & 0xFF);
    report[5] = (UCHAR)((dy >> 8) & 0xFF);
    report[6] = (UCHAR)wheel;
    report[7] = (UCHAR)hwheel;
}

static NTSTATUS DsmSubmitInput(_In_ PDSM_DEVICE_CONTEXT ctx, _In_ const DSM_VMOUSE_INPUT *in)
{
    UCHAR report[DSM_VMOUSE_REPORT_BYTES];
    HID_XFER_PACKET packet;
    NTSTATUS status;

    DsmBuildReport(in, report);
    RtlZeroMemory(&packet, sizeof(packet));
    packet.reportId = DSM_VMOUSE_REPORT_ID;
    packet.reportBuffer = report;
    packet.reportBufferLen = DSM_VMOUSE_REPORT_BYTES;

    /* The wait lock keeps VhfHandle alive for the duration of the VHF call:
       ReleaseHardware must acquire the same lock before detaching/deleting it. */
    WdfWaitLockAcquire(ctx->Lock, NULL);
    if (ctx->VhfHandle == NULL) {
        status = (ctx->StartError != STATUS_SUCCESS) ? ctx->StartError : STATUS_DEVICE_NOT_READY;
    } else {
        status = VhfReadReportSubmit(ctx->VhfHandle, &packet);
    }
    WdfWaitLockRelease(ctx->Lock);
    return status;
}

/* Build the 16-byte generic HID Game Pad report (Report ID 2). */
static VOID DsmBuildGamepadReport(_In_ const DSM_VMOUSE_GAMEPAD_INPUT *in,
                                  _Out_writes_(DSM_VMOUSE_GAMEPAD_REPORT_BYTES) UCHAR *report)
{
    UCHAR hat = (in->hat <= (UCHAR)DSM_HAT_CENTERED) ? in->hat : (UCHAR)DSM_HAT_CENTERED;

    report[0] = (UCHAR)DSM_VMOUSE_GAMEPAD_REPORT_ID;
    report[1] = (UCHAR)(in->buttons & 0xFF);
    report[2] = (UCHAR)((in->buttons >> 8) & 0xFF);
    report[3] = (UCHAR)(hat & 0x0F); /* high nibble: constant padding */
    report[4] = (UCHAR)(in->x & 0xFF);
    report[5] = (UCHAR)((in->x >> 8) & 0xFF);
    report[6] = (UCHAR)(in->y & 0xFF);
    report[7] = (UCHAR)((in->y >> 8) & 0xFF);
    report[8] = (UCHAR)(in->z & 0xFF);
    report[9] = (UCHAR)((in->z >> 8) & 0xFF);
    report[10] = (UCHAR)(in->rx & 0xFF);
    report[11] = (UCHAR)((in->rx >> 8) & 0xFF);
    report[12] = (UCHAR)(in->ry & 0xFF);
    report[13] = (UCHAR)((in->ry >> 8) & 0xFF);
    report[14] = (UCHAR)(in->rz & 0xFF);
    report[15] = (UCHAR)((in->rz >> 8) & 0xFF);
}

/*
 * Build the 12-byte Logitech RumblePad 2 input report (Report ID 2) from the
 * generic 16-button/6-axis gamepad payload sent by the application:
 *   Generic button bit -> RumblePad 2 button:
 *     0 Cross   -> 3 (A / bottom)      1 Circle -> 2 (B / right)
 *     2 Square  -> 4 (X / left)        3 Triangle -> 1 (Y / top)
 *     4 L1      -> 5                   5 R1 -> 6
 *     6 L2      -> 7                   7 R2 -> 8
 *     8 Create  -> 9 (Select)          9 Options -> 10 (Start)
 *     10 L3     -> 11                  11 R3 -> 12
 *   (PS, touchpad click and mute are not part of the RumblePad 2 layout.)
 *   Axes: X=LX, Y=LY, Z=RX, Rz=RY; triggers are digital buttons 7/8 only.
 */
static VOID DsmBuildRumblepadReport(_In_ const DSM_VMOUSE_GAMEPAD_INPUT *in,
                                   _Out_writes_(DSM_RUMBLEPAD_REPORT_BYTES) UCHAR *report)
{
    UINT16 g = in->buttons;
    UINT16 b = 0;
    UCHAR hat = (in->hat <= (UCHAR)DSM_HAT_CENTERED) ? in->hat : (UCHAR)DSM_HAT_CENTERED;

    if (g & (1u << 3))  b |= (UINT16)(1u << 0);  /* Triangle -> Button 1 (Y) */
    if (g & (1u << 1))  b |= (UINT16)(1u << 1);  /* Circle   -> Button 2 (B) */
    if (g & (1u << 0))  b |= (UINT16)(1u << 2);  /* Cross    -> Button 3 (A) */
    if (g & (1u << 2))  b |= (UINT16)(1u << 3);  /* Square   -> Button 4 (X) */
    if (g & (1u << 4))  b |= (UINT16)(1u << 4);  /* L1 -> Button 5 */
    if (g & (1u << 5))  b |= (UINT16)(1u << 5);  /* R1 -> Button 6 */
    if (g & (1u << 6))  b |= (UINT16)(1u << 6);  /* L2 -> Button 7 */
    if (g & (1u << 7))  b |= (UINT16)(1u << 7);  /* R2 -> Button 8 */
    if (g & (1u << 8))  b |= (UINT16)(1u << 8);  /* Create   -> Button 9 (Select) */
    if (g & (1u << 9))  b |= (UINT16)(1u << 9);  /* Options  -> Button 10 (Start) */
    if (g & (1u << 10)) b |= (UINT16)(1u << 10); /* L3 -> Button 11 */
    if (g & (1u << 11)) b |= (UINT16)(1u << 11); /* R3 -> Button 12 */

    report[0] = (UCHAR)DSM_VMOUSE_GAMEPAD_REPORT_ID;
    report[1] = (UCHAR)(b & 0xFF);
    report[2] = (UCHAR)((b >> 8) & 0x3F);
    report[3] = (UCHAR)(hat & 0x0F); /* high nibble: constant padding */
    report[4] = (UCHAR)(in->x & 0xFF);
    report[5] = (UCHAR)((in->x >> 8) & 0xFF);
    report[6] = (UCHAR)(in->y & 0xFF);
    report[7] = (UCHAR)((in->y >> 8) & 0xFF);
    report[8] = (UCHAR)(in->z & 0xFF);
    report[9] = (UCHAR)((in->z >> 8) & 0xFF);
    report[10] = (UCHAR)(in->rx & 0xFF); /* Rz axis = right stick Y */
    report[11] = (UCHAR)((in->rx >> 8) & 0xFF);
}

static NTSTATUS DsmSubmitGamepad(_In_ PDSM_DEVICE_CONTEXT ctx, _In_ const DSM_VMOUSE_GAMEPAD_INPUT *in)
{
    UCHAR report[DSM_VMOUSE_GAMEPAD_REPORT_BYTES];
    HID_XFER_PACKET packet;
    NTSTATUS status;

    /* Same lifetime lock as DsmSubmitInput: VhfDelete in ReleaseHardware /
       DsmSwitchMode cannot run while a gamepad report is being submitted.
       The report layout is chosen under the lock from the active mode. */
    WdfWaitLockAcquire(ctx->Lock, NULL);
    if (ctx->VhfHandle == NULL) {
        status = (ctx->StartError != STATUS_SUCCESS) ? ctx->StartError : STATUS_DEVICE_NOT_READY;
    } else {
        ULONG reportLen;
        if (ctx->Mode == DSM_GAMEPAD_MODE_RUMBLEPAD2) {
            DsmBuildRumblepadReport(in, report);
            reportLen = DSM_RUMBLEPAD_REPORT_BYTES;
        } else {
            DsmBuildGamepadReport(in, report);
            reportLen = DSM_VMOUSE_GAMEPAD_REPORT_BYTES;
        }
        RtlZeroMemory(&packet, sizeof(packet));
        packet.reportId = DSM_VMOUSE_GAMEPAD_REPORT_ID;
        packet.reportBuffer = report;
        packet.reportBufferLen = reportLen;
        status = VhfReadReportSubmit(ctx->VhfHandle, &packet);
    }
    WdfWaitLockRelease(ctx->Lock);
    return status;
}

VOID DsmEvtIoDeviceControl(_In_ WDFQUEUE Queue, _In_ WDFREQUEST Request,
                           _In_ size_t OutputBufferLength, _In_ size_t InputBufferLength,
                           _In_ ULONG IoControlCode)
{
    WDFDEVICE device = WdfIoQueueGetDevice(Queue);
    PDSM_DEVICE_CONTEXT ctx = DsmGetDeviceContext(device);
    NTSTATUS status = STATUS_INVALID_DEVICE_REQUEST;

    switch (IoControlCode) {
    case IOCTL_DSM_VMOUSE_PING: {
        PUINT32 out = NULL;
        if (OutputBufferLength < sizeof(UINT32)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        status = WdfRequestRetrieveOutputBuffer(Request, sizeof(UINT32), (PVOID *)&out, NULL);
        if (!NT_SUCCESS(status)) {
            break;
        }
        *out = DSM_VMOUSE_ABI_VERSION;
        WdfRequestSetInformation(Request, sizeof(UINT32));
        break;
    }

    case IOCTL_DSM_VMOUSE_INPUT: {
        PDSM_VMOUSE_INPUT in = NULL;
        if (InputBufferLength < sizeof(DSM_VMOUSE_INPUT)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        status = WdfRequestRetrieveInputBuffer(Request, sizeof(DSM_VMOUSE_INPUT), (PVOID *)&in, NULL);
        if (!NT_SUCCESS(status)) {
            break;
        }
        if (in->flags != 0) {
            status = STATUS_INVALID_PARAMETER;
            break;
        }
        status = DsmSubmitInput(ctx, in);
        break;
    }

    case IOCTL_DSM_VMOUSE_GAMEPAD: {
        PDSM_VMOUSE_GAMEPAD_INPUT in = NULL;
        if (InputBufferLength < sizeof(DSM_VMOUSE_GAMEPAD_INPUT)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        status = WdfRequestRetrieveInputBuffer(Request, sizeof(DSM_VMOUSE_GAMEPAD_INPUT), (PVOID *)&in, NULL);
        if (!NT_SUCCESS(status)) {
            break;
        }
        if (in->flags != 0 || in->hat > (UINT8)DSM_HAT_CENTERED) {
            status = STATUS_INVALID_PARAMETER;
            break;
        }
        status = DsmSubmitGamepad(ctx, in);
        break;
    }

    case IOCTL_DSM_VMOUSE_SET_MODE: {
        PUINT32 in = NULL;
        if (InputBufferLength < sizeof(UINT32)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        status = WdfRequestRetrieveInputBuffer(Request, sizeof(UINT32), (PVOID *)&in, NULL);
        if (!NT_SUCCESS(status)) {
            break;
        }
        status = DsmSwitchMode(ctx, device, *in);
        break;
    }

    case IOCTL_DSM_VMOUSE_GET_MODE: {
        PUINT32 out = NULL;
        if (OutputBufferLength < sizeof(UINT32)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        status = WdfRequestRetrieveOutputBuffer(Request, sizeof(UINT32), (PVOID *)&out, NULL);
        if (!NT_SUCCESS(status)) {
            break;
        }
        WdfWaitLockAcquire(ctx->Lock, NULL);
        *out = ctx->Mode;
        WdfWaitLockRelease(ctx->Lock);
        WdfRequestSetInformation(Request, sizeof(UINT32));
        break;
    }

    case IOCTL_DSM_VMOUSE_GET_FEEDBACK: {
        PDSM_VMOUSE_FEEDBACK out = NULL;
        if (OutputBufferLength < sizeof(DSM_VMOUSE_FEEDBACK)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        status = WdfRequestRetrieveOutputBuffer(Request, sizeof(DSM_VMOUSE_FEEDBACK), (PVOID *)&out, NULL);
        if (!NT_SUCCESS(status)) {
            break;
        }
        DsmGetFeedback(ctx, out);
        WdfRequestSetInformation(Request, sizeof(DSM_VMOUSE_FEEDBACK));
        break;
    }

    case IOCTL_DSM_VMOUSE_RESET: {
        DSM_VMOUSE_INPUT zero;
        DSM_VMOUSE_GAMEPAD_INPUT neutral;
        NTSTATUS mouseStatus;

        RtlZeroMemory(&zero, sizeof(zero));
        mouseStatus = DsmSubmitInput(ctx, &zero);

        RtlZeroMemory(&neutral, sizeof(neutral));
        neutral.hat = (UINT8)DSM_HAT_CENTERED;
        neutral.x = (UINT16)DSM_GAMEPAD_AXIS_MID;
        neutral.y = (UINT16)DSM_GAMEPAD_AXIS_MID;
        neutral.z = (UINT16)DSM_GAMEPAD_AXIS_MID;
        neutral.rx = (UINT16)DSM_GAMEPAD_AXIS_MID;
        neutral.ry = (UINT16)DSM_GAMEPAD_AXIS_MID;
        neutral.rz = (UINT16)DSM_GAMEPAD_AXIS_MID;
        status = DsmSubmitGamepad(ctx, &neutral);
        WdfSpinLockAcquire(ctx->FeedbackLock);
        DsmResetFeedbackLocked(ctx);
        WdfSpinLockRelease(ctx->FeedbackLock);
        if (!NT_SUCCESS(mouseStatus)) {
            /* Preserve the mouse error, but both reports were attempted so
               neither stuck buttons nor a stuck axis can survive RESET. */
            status = mouseStatus;
        }
        break;
    }

    default:
        status = STATUS_INVALID_DEVICE_REQUEST;
        break;
    }

    WdfRequestComplete(Request, status);
}
