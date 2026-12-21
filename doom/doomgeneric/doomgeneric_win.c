//
// doomgeneric_win.c -- Win32 GDI backend for doomgeneric.
//
// Standalone "DOOM - DualSense Mouse" build.
// Based on the upstream doomgeneric_win.c (GPL-2.0, see LICENSE).
//
// Notes:
//   * 640x400 BGRA software framebuffer (DG_ScreenBuffer) presented via GDI
//     (StretchDIBits) into a regular WS_OVERLAPPEDWINDOW window.
//   * Resizing the window scales the picture to the client area.
//   * Keyboard: arrows + Ctrl (fire), Space (use), Shift (run), Alt (strafe),
//     Enter, Esc, Tab, Backspace, F1-F12, letters and digits.
//   * No sound (FEATURE_SOUND is not enabled).
//

#include "doomkeys.h"
#include "doomgeneric.h"
#include "d_event.h"

#include <ctype.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>

// Implemented in i_video.c: true while DOOM is in a level and the mouse
// should turn/move the player (false in menus, pause, demos, finales).
extern int I_IsGrabbingMouse(void);

static const wchar_t kWindowClassName[] = L"DualSenseMouseDoomWindow";
static const wchar_t kWindowTitle[] = L"DOOM \u2014 DualSense Mouse";

// Top-down 32-bit BGRA DIB matching DG_ScreenBuffer (RGBA8888 in memory on
// little-endian: bytes B, G, R, A).
static BITMAPINFO s_Bmi = {
    {
        sizeof(BITMAPINFOHEADER),
        DOOMGENERIC_RESX,
        -DOOMGENERIC_RESY,
        1,
        32,
        BI_RGB,
        0,
        0,
        0,
        0,
        0
    },
    { { 0, 0, 0, 0 } }
};

static HWND s_Hwnd = NULL;
static HDC s_Hdc = NULL;
static DWORD s_CreatedTick = 0;
static DWORD s_LastFocusAttempt = 0;
static int s_FocusAttempts = 0;

// Bring the freshly created DOOM window to the foreground even when the
// launcher was started from a background service / browser tab and Windows'
// foreground lock would otherwise leave it unfocused (DOOM would then only
// play its attract-mode demos because no keys reach it).
static void forceForegroundWindow(HWND hwnd)
{
	HWND fg = GetForegroundWindow();
	DWORD fgThread = (fg != NULL) ? GetWindowThreadProcessId(fg, NULL) : 0;
	DWORD myThread = GetCurrentThreadId();
	BOOL attached = FALSE;

	if (fgThread != 0 && fgThread != myThread)
	{
		attached = AttachThreadInput(myThread, fgThread, TRUE);
	}
	ShowWindow(hwnd, SW_SHOW);
	BringWindowToTop(hwnd);
	SetForegroundWindow(hwnd);
	SetActiveWindow(hwnd);
	SetFocus(hwnd);
	if (attached)
	{
		AttachThreadInput(myThread, fgThread, FALSE);
	}
}

#define KEYQUEUE_SIZE 256

static unsigned short s_KeyQueue[KEYQUEUE_SIZE];
static unsigned int s_KeyQueueWriteIndex = 0;
static unsigned int s_KeyQueueReadIndex = 0;
static unsigned char s_KeyDown[256];

static unsigned char convertToDoomKey(unsigned int key)
{
	switch (key)
	{
	case VK_RETURN:
		return KEY_ENTER;
	case VK_ESCAPE:
		return KEY_ESCAPE;
	case VK_LEFT:
		return KEY_LEFTARROW;
	case VK_RIGHT:
		return KEY_RIGHTARROW;
	case VK_UP:
		return KEY_UPARROW;
	case VK_DOWN:
		return KEY_DOWNARROW;
	case VK_CONTROL:
		return KEY_FIRE;
	case VK_SPACE:
		return KEY_USE;
	case VK_SHIFT:
		return KEY_RSHIFT;
	case VK_MENU:
		return KEY_LALT;
	case VK_TAB:
		return KEY_TAB;
	case VK_BACK:
		return KEY_BACKSPACE;
	case VK_OEM_MINUS:
		return KEY_MINUS;
	case VK_OEM_PLUS:
		return KEY_EQUALS;
	case VK_F1:
		return KEY_F1;
	case VK_F2:
		return KEY_F2;
	case VK_F3:
		return KEY_F3;
	case VK_F4:
		return KEY_F4;
	case VK_F5:
		return KEY_F5;
	case VK_F6:
		return KEY_F6;
	case VK_F7:
		return KEY_F7;
	case VK_F8:
		return KEY_F8;
	case VK_F9:
		return KEY_F9;
	case VK_F10:
		return KEY_F10;
	case VK_F11:
		return KEY_F11;
	case VK_F12:
		return KEY_F12;
	case VK_PAUSE:
		return KEY_PAUSE;
	default:
		if (key >= 'A' && key <= 'Z')
		{
			return (unsigned char)tolower((int)key);
		}
		if (key >= '0' && key <= '9')
		{
			return (unsigned char)key;
		}
		return 0;
	}
}

static void addKeyToQueue(int pressed, unsigned int keyCode)
{
	unsigned char key = convertToDoomKey(keyCode);
	unsigned int next;

	if (key == 0)
	{
		return;
	}

	next = (s_KeyQueueWriteIndex + 1) % KEYQUEUE_SIZE;
	if (next == s_KeyQueueReadIndex)
	{
		// Queue is full: drop the newest event rather than corrupting the ring.
		return;
	}

	s_KeyQueue[s_KeyQueueWriteIndex] =
		(unsigned short)((((pressed != 0) ? 1u : 0u) << 8) | key);
	s_KeyQueueWriteIndex = next;
}

static void queueKeyEvent(int pressed, unsigned int keyCode)
{
	unsigned int vk = keyCode & 0xFF;

	if (pressed)
	{
		s_KeyDown[vk] = 1;
	}
	else
	{
		s_KeyDown[vk] = 0;
	}

	addKeyToQueue(pressed, keyCode);
}

static void releaseAllKeys(void)
{
	unsigned int vk;

	for (vk = 0; vk < 256; ++vk)
	{
		if (s_KeyDown[vk])
		{
			s_KeyDown[vk] = 0;
			addKeyToQueue(0, vk);
		}
	}
}

// ===========================================================================
// Direct gamepad input channel (shared memory, mirrors src/doom.rs)
// ===========================================================================
//
// The DualSense Mouse app writes the current DOOM key states and a ring of
// one-shot key taps into this mapping. Reading it here (instead of relying on
// SendInput + window focus) means the gamepad works in DOOM even when another
// window owns the OS focus, and it never touches the keyboard layout.

#define DSM_DOOM_MAGIC 0x494D5344u
#define DSM_DOOM_VERSION 1u
#define DSM_MAX_HELD 12
#define DSM_TAPS 16
#define DSM_DOOM_SHM_NAME L"Local\\DualSenseMouse.DoomInput.v1"

typedef struct DsmDoomShared
{
	volatile LONG seq;
	unsigned int magic;
	unsigned int version;
	unsigned int active;
	unsigned int heldCount;
	unsigned short held[DSM_MAX_HELD];
	unsigned short pad0;
	unsigned int tapSeq;
	unsigned short taps[DSM_TAPS];
	unsigned int mouseEnabled;
	int mouseSensX1000;
	unsigned int mouseInvertY;
	unsigned int reserved[4];
} DsmDoomShared;

typedef char dsm_doom_shared_size_check[sizeof(DsmDoomShared) == 112 ? 1 : -1];

static HANDLE s_ShmHandle = NULL;
static DsmDoomShared *s_Shared = NULL;
static unsigned char s_DoomHeld[256];
static unsigned int s_LastTapSeq = 0;
static int s_TapBaselineSet = 0;

static int readSharedSnapshot(DsmDoomShared *out)
{
	int tries;

	if (s_Shared == NULL || out == NULL)
	{
		return 0;
	}
	for (tries = 0; tries < 8; ++tries)
	{
		LONG s1 = InterlockedCompareExchange(&s_Shared->seq, 0, 0);
		DsmDoomShared tmp;

		if (s1 & 1)
		{
			continue;
		}
		MemoryBarrier();
		memcpy(&tmp, (const void *)s_Shared, sizeof(tmp));
		MemoryBarrier();
		if (InterlockedCompareExchange(&s_Shared->seq, 0, 0) == s1)
		{
			*out = tmp;
			return 1;
		}
	}
	return 0;
}

static void dsmOpenShared(void)
{
	s_ShmHandle = OpenFileMappingW(FILE_MAP_ALL_ACCESS, FALSE, DSM_DOOM_SHM_NAME);
	if (s_ShmHandle == NULL)
	{
		return;
	}
	s_Shared = (DsmDoomShared *)MapViewOfFile(s_ShmHandle, FILE_MAP_ALL_ACCESS, 0, 0,
	                                          sizeof(DsmDoomShared));
	if (s_Shared == NULL)
	{
		CloseHandle(s_ShmHandle);
		s_ShmHandle = NULL;
		return;
	}
	if (s_Shared->magic != DSM_DOOM_MAGIC || s_Shared->version != DSM_DOOM_VERSION)
	{
		UnmapViewOfFile(s_Shared);
		s_Shared = NULL;
		CloseHandle(s_ShmHandle);
		s_ShmHandle = NULL;
	}
}

static void pushDoomKeyEvent(int pressed, unsigned char key)
{
	unsigned int next;

	if (key == 0)
	{
		return;
	}
	next = (s_KeyQueueWriteIndex + 1) % KEYQUEUE_SIZE;
	if (next == s_KeyQueueReadIndex)
	{
		return; // queue full: drop newest
	}
	s_KeyQueue[s_KeyQueueWriteIndex] =
		(unsigned short)((((pressed != 0) ? 1u : 0u) << 8) | key);
	s_KeyQueueWriteIndex = next;
}

static void queueDoomKey(int pressed, unsigned char key)
{
	if (key == 0)
	{
		return;
	}
	s_DoomHeld[key] = pressed ? 1 : 0;
	pushDoomKeyEvent(pressed, key);
}

static void releaseDoomKeys(void)
{
	int k;

	for (k = 1; k < 256; ++k)
	{
		if (s_DoomHeld[k])
		{
			s_DoomHeld[k] = 0;
			pushDoomKeyEvent(0, (unsigned char)k);
		}
	}
}

// ---- Mouse state (Raw Input) ----
static int s_MouseButtons = 0; // bit0 L, bit1 R, bit2 M, bit3 wheel-up, bit4 wheel-down
static int s_RawDX = 0;
static int s_RawDY = 0;
static int s_CursorHidden = 0;
static int s_CursorClipped = 0;
static int s_LastPostedButtons = 0;
static int s_MouseEnabled = 1;
static int s_MouseSensX1000 = 1000;
static int s_MouseInvertY = 0;

static void dsmSetCursorHidden(int hide)
{
	if (hide)
	{
		// Keep the (hidden) system cursor inside the DOOM window while playing
		// so a real left-click and Raw Input presses always land on DOOM even
		// when the mouse is moved far. Raw Input relative motion keeps working
		// regardless of clipping. Re-applied every frame (covers fullscreen).
		RECT rc;
		if (s_Hwnd != NULL && GetClientRect(s_Hwnd, &rc))
		{
			MapWindowPoints(s_Hwnd, NULL, (POINT *)&rc, 2);
			if (ClipCursor(&rc))
			{
				s_CursorClipped = 1;
			}
		}
		if (!s_CursorHidden)
		{
			ShowCursor(FALSE);
			s_CursorHidden = 1;
		}
	}
	else
	{
		if (s_CursorClipped)
		{
			ClipCursor(NULL);
			s_CursorClipped = 0;
		}
		if (s_CursorHidden)
		{
			ShowCursor(TRUE);
			s_CursorHidden = 0;
		}
	}
}

static void dsmResetMouseState(void)
{
	s_MouseButtons = 0;
	s_RawDX = 0;
	s_RawDY = 0;
}

static void dsmRegisterMouse(HWND hwnd)
{
	RAWINPUTDEVICE rid;

	rid.usUsagePage = 0x01; // Generic Desktop Controls
	rid.usUsage = 0x02;     // Mouse
	rid.dwFlags = 0;        // receive only while the DOOM window is foreground
	rid.hwndTarget = hwnd;
	RegisterRawInputDevices(&rid, 1, sizeof(rid));
}

static void dsmHandleRawInput(HWND hwnd, LPARAM lParam)
{
	RAWINPUT ri;
	UINT size = sizeof(ri);

	if (GetRawInputData((HRAWINPUT)lParam, RID_INPUT, &ri, &size,
	                    sizeof(RAWINPUTHEADER)) == (UINT)-1)
	{
		return;
	}
	if (ri.header.dwType != RIM_TYPEMOUSE || GetForegroundWindow() != hwnd)
	{
		return;
	}
	{
		const RAWMOUSE *m = &ri.data.mouse;
		USHORT f = m->usButtonFlags;

		if ((m->usFlags & MOUSE_MOVE_ABSOLUTE) == 0)
		{
			s_RawDX += m->lLastX;
			s_RawDY += m->lLastY;
		}
		if (f & RI_MOUSE_LEFT_BUTTON_DOWN) s_MouseButtons |= 1;
		if (f & RI_MOUSE_LEFT_BUTTON_UP) s_MouseButtons &= ~1;
		if (f & RI_MOUSE_RIGHT_BUTTON_DOWN) s_MouseButtons |= 2;
		if (f & RI_MOUSE_RIGHT_BUTTON_UP) s_MouseButtons &= ~2;
		if (f & RI_MOUSE_MIDDLE_BUTTON_DOWN) s_MouseButtons |= 4;
		if (f & RI_MOUSE_MIDDLE_BUTTON_UP) s_MouseButtons &= ~4;
		if (f & RI_MOUSE_WHEEL)
		{
			SHORT d = (SHORT)m->usButtonData;
			if (d > 0) s_MouseButtons |= (1 << 3);      // wheel up: previous weapon
			else if (d < 0) s_MouseButtons |= (1 << 4); // wheel down: next weapon
		}
	}
}

// Read the shared-memory snapshot: update mouse settings, diff held DOOM keys,
// drain key taps. Called once per frame before the mouse events are posted.
static void dsmPollShared(void)
{
	DsmDoomShared s;
	unsigned int i, n;

	if (!readSharedSnapshot(&s))
	{
		return;
	}
	s_MouseEnabled = s.mouseEnabled ? 1 : 0;
	s_MouseSensX1000 = s.mouseSensX1000;
	if (s_MouseSensX1000 < 250) s_MouseSensX1000 = 250;
	if (s_MouseSensX1000 > 3000) s_MouseSensX1000 = 3000;
	s_MouseInvertY = s.mouseInvertY ? 1 : 0;

	if (!s.active)
	{
		releaseDoomKeys();
		s_TapBaselineSet = 0;
		return;
	}

	// Held keys: compare the wanted set with what we currently hold.
	{
		unsigned char want[256];
		int k;
		memset(want, 0, sizeof(want));
		n = s.heldCount;
		if (n > DSM_MAX_HELD)
		{
			n = DSM_MAX_HELD;
		}
		for (i = 0; i < n; ++i)
		{
			unsigned short key = s.held[i];
			if (key > 0 && key < 256)
			{
				want[key] = 1;
			}
		}
		for (k = 1; k < 256; ++k)
		{
			if (want[k] && !s_DoomHeld[k])
			{
				queueDoomKey(1, (unsigned char)k);
			}
			else if (!want[k] && s_DoomHeld[k])
			{
				queueDoomKey(0, (unsigned char)k);
			}
		}
	}

	// One-shot taps (menu confirm/cancel/automap). On the first active frame
	// remember the counter baseline so taps from a previous DOOM session are
	// never replayed.
	if (!s_TapBaselineSet)
	{
		s_LastTapSeq = s.tapSeq;
		s_TapBaselineSet = 1;
	}
	else
	{
		unsigned int pending = s.tapSeq - s_LastTapSeq;
		if (pending > DSM_TAPS)
		{
			s_LastTapSeq = s.tapSeq - DSM_TAPS; // skip stale taps after a stall
		}
		while (s_LastTapSeq != s.tapSeq)
		{
			unsigned int idx = s_LastTapSeq % DSM_TAPS;
			unsigned short key = s.taps[idx];
			++s_LastTapSeq;
			if (key > 0 && key < 256)
			{
				queueDoomKey(1, (unsigned char)key);
				queueDoomKey(0, (unsigned char)key);
			}
		}
	}
}

// Translate Raw Input state into DOOM ev_mouse events. Turning happens only
// while playing a level (I_IsGrabbingMouse); button presses are still passed
// in menus so a mouse click can open the control panel from the attract demo.
static void dsmPostMouseInput(void)
{
	int focused;
	int grabbing;
	int buttons;
	int dx = 0;
	int dy = 0;

	if (s_Hwnd == NULL)
	{
		return;
	}
	focused = (GetForegroundWindow() == s_Hwnd) && !IsIconic(s_Hwnd);
	if (!focused)
	{
		dsmResetMouseState();
	}
	grabbing = focused && s_MouseEnabled && I_IsGrabbingMouse();
	buttons = (focused && s_MouseEnabled) ? (s_MouseButtons & 0x1F) : 0;

	if (focused && s_MouseEnabled && grabbing)
	{
		double scale = (double)s_MouseSensX1000 / 1000.0;
		double fx = (double)s_RawDX * scale;
		double fy = -(double)s_RawDY * scale; // raw Y down = negative DOOM Y = back
		if (s_MouseInvertY)
		{
			fy = -fy;
		}
		dx = (int)(fx >= 0.0 ? fx + 0.5 : fx - 0.5);
		dy = (int)(fy >= 0.0 ? fy + 0.5 : fy - 0.5);
		if (dx > 512) dx = 512;
		if (dx < -512) dx = -512;
		if (dy > 512) dy = 512;
		if (dy < -512) dy = -512;
	}
	s_RawDX = 0;
	s_RawDY = 0;

	if (dx != 0 || dy != 0 || buttons != 0 || s_LastPostedButtons != 0)
	{
		event_t ev;
		ev.type = ev_mouse;
		ev.data1 = buttons;
		ev.data2 = dx;
		ev.data3 = dy;
		ev.data4 = 0;
		D_PostEvent(&ev);
	}
	s_LastPostedButtons = buttons;
	s_MouseButtons &= 0x07; // wheel-up/down bits are single-frame pulses

	dsmSetCursorHidden(grabbing);
}

static void presentFrame(HDC hdc)
{
	RECT rc;
	int width;
	int height;

	if (hdc == NULL || DG_ScreenBuffer == NULL)
	{
		return;
	}

	GetClientRect(s_Hwnd, &rc);
	width = rc.right - rc.left;
	height = rc.bottom - rc.top;
	if (width <= 0 || height <= 0)
	{
		return;
	}

	SetStretchBltMode(hdc, COLORONCOLOR);
	StretchDIBits(hdc, 0, 0, width, height, 0, 0,
	              DOOMGENERIC_RESX, DOOMGENERIC_RESY,
	              DG_ScreenBuffer, &s_Bmi, DIB_RGB_COLORS, SRCCOPY);
}

static int s_Fullscreen = 0;
static WINDOWPLACEMENT s_SavedPlacement = { sizeof(WINDOWPLACEMENT) };
static LONG_PTR s_SavedStyle = 0;

// Alt+Enter / F11: borderless fullscreen on the current monitor, and back.
static void toggleFullscreen(HWND hwnd)
{
	if (!s_Fullscreen)
	{
		MONITORINFO mi;
		HMONITOR mon;
		mi.cbSize = sizeof(mi);
		if (!GetWindowPlacement(hwnd, &s_SavedPlacement))
		{
			return;
		}
		s_SavedStyle = GetWindowLongPtrW(hwnd, GWL_STYLE);
		mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
		if (mon == NULL || !GetMonitorInfoW(mon, &mi))
		{
			return;
		}
		SetWindowLongPtrW(hwnd, GWL_STYLE,
			(s_SavedStyle & ~(WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX |
			                  WS_MAXIMIZEBOX | WS_SYSMENU)) | WS_POPUP);
		SetWindowPos(hwnd, HWND_TOP, mi.rcMonitor.left, mi.rcMonitor.top,
			mi.rcMonitor.right - mi.rcMonitor.left,
			mi.rcMonitor.bottom - mi.rcMonitor.top,
			SWP_FRAMECHANGED | SWP_NOOWNERZORDER | SWP_SHOWWINDOW);
		s_Fullscreen = 1;
	}
	else
	{
		SetWindowLongPtrW(hwnd, GWL_STYLE, s_SavedStyle);
		SetWindowPlacement(hwnd, &s_SavedPlacement);
		SetWindowPos(hwnd, NULL, 0, 0, 0, 0,
			SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER |
			SWP_FRAMECHANGED | SWP_SHOWWINDOW);
		s_Fullscreen = 0;
	}
}

static LRESULT CALLBACK wndProc(HWND hwnd, UINT msg, WPARAM wParam, LPARAM lParam)
{
	switch (msg)
	{
	case WM_CLOSE:
		dsmSetCursorHidden(0);
		releaseAllKeys();
		releaseDoomKeys();
		DestroyWindow(hwnd);
		return 0;

	case WM_DESTROY:
		dsmSetCursorHidden(0);
		releaseDoomKeys();
		if (s_Hdc != NULL)
		{
			ReleaseDC(hwnd, s_Hdc);
			s_Hdc = NULL;
		}
		s_Hwnd = NULL;
		PostQuitMessage(0);
		ExitProcess(0);
		return 0;

	case WM_ERASEBKGND:
		return 1;

	case WM_PAINT:
		{
			PAINTSTRUCT ps;
			HDC hdc = BeginPaint(hwnd, &ps);
			presentFrame(hdc);
			EndPaint(hwnd, &ps);
		}
		return 0;

	case WM_SIZE:
		if (wParam == SIZE_MINIMIZED)
		{
			// Minimized: lift gamepad keys and forget the tap baseline; the
			// next active frame re-applies whatever is still held.
			releaseDoomKeys();
			s_TapBaselineSet = 0;
			dsmResetMouseState();
			dsmSetCursorHidden(0);
		}
		InvalidateRect(hwnd, NULL, FALSE);
		return 0;

	case WM_INPUT:
		dsmHandleRawInput(hwnd, lParam);
		return DefWindowProcW(hwnd, msg, wParam, lParam);

	case WM_GETMINMAXINFO:
		{
			// Do not let the window shrink below the native 640x400 client area.
			MINMAXINFO *mmi = (MINMAXINFO *)lParam;
			RECT rc;
			rc.left = 0;
			rc.top = 0;
			rc.right = DOOMGENERIC_RESX;
			rc.bottom = DOOMGENERIC_RESY;
			AdjustWindowRectEx(&rc, WS_OVERLAPPEDWINDOW, FALSE, 0);
			mmi->ptMinTrackSize.x = rc.right - rc.left;
			mmi->ptMinTrackSize.y = rc.bottom - rc.top;
		}
		return 0;

	case WM_KEYDOWN:
		if (wParam == VK_F11)
		{
			if ((lParam & (1L << 30)) == 0)
			{
				toggleFullscreen(hwnd);
			}
			return 0;
		}
		if ((lParam & (1L << 30)) == 0)
		{
			// Ignore auto-repeat: Doom tracks held keys itself.
			queueKeyEvent(1, (unsigned int)wParam);
		}
		return 0;

	case WM_KEYUP:
		queueKeyEvent(0, (unsigned int)wParam);
		return 0;

	case WM_SYSKEYDOWN:
		if (wParam == VK_F4 && (lParam & (1L << 29)) != 0)
		{
			// Keep Alt+F4 working as the system close shortcut.
			return DefWindowProcW(hwnd, msg, wParam, lParam);
		}
		if (wParam == VK_RETURN && (lParam & (1L << 29)) != 0)
		{
			// Alt+Enter: toggle borderless fullscreen.
			if ((lParam & (1L << 30)) == 0)
			{
				toggleFullscreen(hwnd);
			}
			return 0;
		}
		if ((lParam & (1L << 30)) == 0)
		{
			queueKeyEvent(1, (unsigned int)wParam);
		}
		return 0;

	case WM_SYSKEYUP:
		queueKeyEvent(0, (unsigned int)wParam);
		return 0;

	case WM_SYSCHAR:
		// Swallow Alt+key menu beeps.
		return 0;

	case WM_KILLFOCUS:
		// Physical keyboard keys and mouse buttons must not stick after
		// switching away. Synthetic gamepad keys deliberately stay held:
		// the shared-memory gamepad channel works without window focus.
		releaseAllKeys();
		dsmResetMouseState();
		dsmSetCursorHidden(0);
		return 0;

	case WM_ACTIVATE:
		if (LOWORD(wParam) == WA_INACTIVE)
		{
			releaseAllKeys();
			dsmResetMouseState();
			dsmSetCursorHidden(0);
		}
		return DefWindowProcW(hwnd, msg, wParam, lParam);

	default:
		return DefWindowProcW(hwnd, msg, wParam, lParam);
	}
}

void DG_Init(void)
{
	WNDCLASSEXW wc;
	RECT rect;
	HINSTANCE hInstance = GetModuleHandleW(NULL);
	HICON hIcon = LoadIconW(NULL, MAKEINTRESOURCEW(32512)); // IDI_APPLICATION

	memset(&wc, 0, sizeof(wc));
	wc.cbSize = sizeof(wc);
	wc.style = CS_HREDRAW | CS_VREDRAW;
	wc.lpfnWndProc = wndProc;
	wc.cbClsExtra = 0;
	wc.cbWndExtra = 0;
	wc.hInstance = hInstance;
	wc.hIcon = hIcon;
	wc.hCursor = LoadCursorW(NULL, MAKEINTRESOURCEW(32512)); // IDC_ARROW
	wc.hbrBackground = NULL;
	wc.lpszMenuName = NULL;
	wc.lpszClassName = kWindowClassName;
	wc.hIconSm = hIcon;

	if (!RegisterClassExW(&wc))
	{
		MessageBoxW(NULL, L"Window registration failed.", kWindowTitle,
		            MB_OK | MB_ICONERROR);
		exit(1);
	}

	rect.left = 0;
	rect.top = 0;
	rect.right = DOOMGENERIC_RESX;
	rect.bottom = DOOMGENERIC_RESY;
	AdjustWindowRectEx(&rect, WS_OVERLAPPEDWINDOW, FALSE, 0);

	s_Hwnd = CreateWindowExW(0, kWindowClassName, kWindowTitle,
	                         WS_OVERLAPPEDWINDOW,
	                         CW_USEDEFAULT, CW_USEDEFAULT,
	                         rect.right - rect.left, rect.bottom - rect.top,
	                         NULL, NULL, hInstance, NULL);
	if (s_Hwnd == NULL)
	{
		MessageBoxW(NULL, L"Window creation failed.", kWindowTitle,
		            MB_OK | MB_ICONERROR);
		exit(1);
	}

	s_Hdc = GetDC(s_Hwnd);
	ShowWindow(s_Hwnd, SW_SHOW);
	UpdateWindow(s_Hwnd);
	forceForegroundWindow(s_Hwnd);

	memset(s_KeyQueue, 0, sizeof(s_KeyQueue));
	memset(s_KeyDown, 0, sizeof(s_KeyDown));
	s_KeyQueueWriteIndex = 0;
	s_KeyQueueReadIndex = 0;

	// Direct gamepad channel + native mouse capture.
	dsmOpenShared();
	dsmRegisterMouse(s_Hwnd);
	memset(s_DoomHeld, 0, sizeof(s_DoomHeld));
	s_LastTapSeq = 0;
	s_TapBaselineSet = 0;
	dsmResetMouseState();
	s_LastPostedButtons = 0;
	s_CreatedTick = GetTickCount();
	s_LastFocusAttempt = s_CreatedTick;
	s_FocusAttempts = 0;
}

void DG_DrawFrame(void)
{
	MSG msg;

	while (PeekMessageW(&msg, NULL, 0, 0, PM_REMOVE))
	{
		if (msg.message == WM_QUIT)
		{
			ExitProcess(0);
		}
		TranslateMessage(&msg);
		DispatchMessageW(&msg);
	}

	// When minimized, keep processing messages and game time but skip GDI
	// presentation; the parent also trims the working set. This is a
	// cooperative pause that keeps the window responsive when restored
	// (unlike NtSuspendProcess, which makes Explorer's restore wait).
	if (IsIconic(s_Hwnd))
	{
		// Minimized: skip GDI work and yield so the parent can page out the
		// working set; messages above are still pumped, so restoring the window
		// is instant and never deadlocks.
		releaseDoomKeys();
		s_TapBaselineSet = 0;
		dsmResetMouseState();
		dsmSetCursorHidden(0);
		Sleep(25);
		return;
	}

	// The launcher is often a background process (browser UI), so Windows'
	// foreground lock can still keep the fresh DOOM window behind another
	// window. Retry briefly until DOOM really owns the foreground.
	if (s_FocusAttempts < 8 && (GetTickCount() - s_CreatedTick) < 1500)
	{
		if (GetForegroundWindow() == s_Hwnd)
		{
			s_FocusAttempts = 8;
		}
		else if ((GetTickCount() - s_LastFocusAttempt) >= 120)
		{
			s_LastFocusAttempt = GetTickCount();
			++s_FocusAttempts;
			forceForegroundWindow(s_Hwnd);
		}
	}

	dsmPollShared();
	dsmPostMouseInput();

	if (s_Hdc != NULL)
	{
		presentFrame(s_Hdc);
	}
}

void DG_SleepMs(uint32_t ms)
{
	Sleep(ms);
}

uint32_t DG_GetTicksMs(void)
{
	return GetTickCount();
}

int DG_GetKey(int *pressed, unsigned char *doomKey)
{
	if (s_KeyQueueReadIndex == s_KeyQueueWriteIndex)
	{
		// Key queue is empty.
		return 0;
	}
	else
	{
		unsigned short keyData = s_KeyQueue[s_KeyQueueReadIndex];
		s_KeyQueueReadIndex = (s_KeyQueueReadIndex + 1) % KEYQUEUE_SIZE;

		*pressed = (keyData >> 8) & 1;
		*doomKey = (unsigned char)(keyData & 0xFF);

		return 1;
	}
}

void DG_SetWindowTitle(const char *title)
{
	// Keep the branded DOOM title instead of letting Doom replace it
	// with the WAD's game description.
	(void)title;
}

static int fileExistsA(const char *path)
{
	DWORD attrs = GetFileAttributesA(path);

	return attrs != INVALID_FILE_ATTRIBUTES &&
	       (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0;
}

static int hasArgumentA(int argc, char **argv, const char *name)
{
	int i;

	for (i = 1; i < argc; ++i)
	{
		if (_stricmp(argv[i], name) == 0)
		{
			return 1;
		}
	}

	return 0;
}

// Doom looks for IWADs (doom1.wad) in the current directory. If doom.exe was
// started from another directory, fall back to the WAD shipped next to it.
static char s_ExeWadPath[MAX_PATH];

static void addExeDirWadArgument(int *argc, char ***argv, char **newArgv)
{
	char exePath[MAX_PATH];
	DWORD len;
	char *slash;
	size_t dirLen;
	int i;

	if (hasArgumentA(*argc, *argv, "-iwad") || fileExistsA("doom1.wad"))
	{
		return;
	}

	len = GetModuleFileNameA(NULL, exePath, MAX_PATH);
	if (len == 0 || len >= MAX_PATH)
	{
		return;
	}

	slash = strrchr(exePath, '\\');
	if (slash == NULL)
	{
		return;
	}

	dirLen = (size_t)(slash - exePath + 1);
	if (dirLen + sizeof("doom1.wad") > sizeof(s_ExeWadPath))
	{
		return;
	}

	memcpy(s_ExeWadPath, exePath, dirLen);
	memcpy(s_ExeWadPath + dirLen, "doom1.wad", sizeof("doom1.wad"));

	if (!fileExistsA(s_ExeWadPath))
	{
		return;
	}

	for (i = 0; i < *argc; ++i)
	{
		newArgv[i] = (*argv)[i];
	}
	newArgv[*argc] = (char *)"-iwad";
	newArgv[*argc + 1] = s_ExeWadPath;
	newArgv[*argc + 2] = NULL;

	*argc += 2;
	*argv = newArgv;
}

int main(int argc, char **argv)
{
	char *argBuf[64];
	char **newArgv = NULL;

	if (argc + 3 <= (int)(sizeof(argBuf) / sizeof(argBuf[0])))
	{
		newArgv = argBuf;
		addExeDirWadArgument(&argc, &argv, newArgv);
	}

	doomgeneric_Create(argc, argv);

	for (;;)
	{
		doomgeneric_Tick();
	}

	return 0;
}
