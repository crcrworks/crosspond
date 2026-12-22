# Archived toast single-line fix

Captured at 3x from the actual `Toast.swift` view hierarchy mounted in a UIKit
host with the app's Geist fonts, dark palette, `Archived` + `Undo`, at the
iPhone 17 Pro width (402 pt) and a narrow width (220 pt). The renderer paints
the capsule backdrop separately because `UIVisualEffectView` glass is drawn by
the system render server and is transparent in an offscreen layer render; the
text, button, spacing, and constraints are the real `Toast` views.

| Width | Before | After |
| --- | --- | --- |
| 402 pt | ![Before at 402 pt](before-402.png) | ![After at 402 pt](after-402.png) |
| 220 pt | ![Before at 220 pt](before-220.png) | ![After at 220 pt](after-220.png) |
