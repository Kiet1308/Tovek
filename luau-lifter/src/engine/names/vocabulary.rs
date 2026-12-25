//! The words the rules know, as numbers: `w::Parent` is the word `Parent`. One
//! that a rule wants to use stands here; the compiler tells if it does not.

// The keywords are known whether a rule names one or not.
#![allow(dead_code, non_upper_case_globals)]

use super::pool::Word;

macro_rules! vocabulary {
    ($($own:ident = $sign:literal),+; $($keyword:ident $(= $spelled:literal)?),+; $($name:ident $(= $text:literal)?),+ $(,)?) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum Place { $($own,)+ $($keyword,)+ $($name),+ }

        $(pub(super) const $own: Word = Word(Place::$own as u32);)+
        $(#[allow(dead_code)] pub(super) const $keyword: Word = Word(Place::$keyword as u32);)+
        $(pub(super) const $name: Word = Word(Place::$name as u32);)+

        /// By their numbers.
        pub(super) const KNOWN: &[&str] =
            &[$($sign,)+ $(vocabulary!(@text $keyword $($spelled)?),)+ $(vocabulary!(@text $name $($text)?)),+];
    };
    (@text $name:ident) => { stringify!($name) };
    (@text $name:ident $text:literal) => { $text };
}

vocabulary! {
    // No word at all, a function that is in no global, `_` and `self`.
    NOTHING = "", UNKNOWN = "?", UNREAD = "_", SELF = "self";

    // The keywords of Luau.
    and, r#break = "break", r#do = "do", r#else = "else", elseif, end, r#false = "false", r#for = "for", function,
    r#if = "if", r#in = "in", local, nil, not, or, repeat, r#return = "return", then, r#true = "true", until,
    r#while = "while";

    Heartbeat, RenderStepped, PreSimulation, PostSimulation, PreRender, PreAnimation, dt, Stepped, time, InputBegan,
    InputEnded, InputChanged, input, gameProcessed, ChildAdded, ChildRemoved, child, DescendantAdded,
    DescendantRemoving, descendant, AncestryChanged, parent, CharacterAdded, CharacterRemoving,
    CharacterAppearanceLoaded, character, PlayerAdded, PlayerRemoving, player, Triggered, PromptTriggered, prompt,
    Touched, TouchEnded, otherPart, OnServerEvent, Seated, active, seatPart, Jumping, FreeFalling, GettingUp, Ragdoll,
    PlatformStanding, FallingDown, Running, Climbing, Swimming, speed, StateChanged, oldState, newState,
    HealthChanged, health, MoveToFinished, reached, AnimationPlayed, animationTrack, KeyframeReached, keyframeName,
    GamepadConnected, GamepadDisconnected, gamepad, LastInputTypeChanged, lastInputType, FocusLost, enterPressed,
    inputObject, TouchPinch, touchPositions, scale, velocity, state, TouchPan, totalTranslation, TouchTap, MessageOut,
    message, messageType, AttributeChanged, attribute, Chatted, recipient, MouseEnter, MouseLeave, MouseMoved,
    MouseButton1Down, MouseButton1Up, MouseButton2Down, MouseButton2Up, MouseWheelForward, MouseWheelBackward, x, y,
    Activated, clickCount, TextBoxFocused, TextBoxFocusReleased, textBox, PromptPurchaseFinished, assetId,
    isPurchased, PromptGamePassPurchaseFinished, gamePassId, wasPurchased, PromptProductPurchaseFinished, userId,
    productId, Equipped, mouse, PlayerMembershipChanged, GetInstanceAddedSignal, GetInstanceRemovedSignal, instance,
    FindFirstChild, WaitForChild, childName, GetAttribute, attributeName, FireClient, InvokeClient,
    GetPlayerFromCharacter, IsDescendantOf, ancestor, IsAncestorOf, LoadAnimation, animation, PivotTo,
    SetPrimaryPartCFrame, cframe, MoveTo, position, IsA, FindFirstChildOfClass, FindFirstChildWhichIsA,
    FindFirstAncestorOfClass, FindFirstAncestorWhichIsA, className, GetPropertyChangedSignal, propertyName,
    FindFirstAncestor, ancestorName, GetService, serviceName, JSONDecode, json, HasTag, AddTag, RemoveTag, tag,
    GetTagged, Raycast, origin, direction, raycastParams, BulkMoveTo, parts, cframes, Lerp, lerp, alpha, TakeDamage,
    amount, rep, count, Kick, AdjustSpeed, AdjustWeight, weight, fadeTime, timeout, recursive, SetAttribute, AddItem,
    lifetime, ApplyImpulse, ApplyAngularImpulse, impulse, GetPlayerByUserId, GetNameFromUserIdAsync,
    GetHumanoidDescriptionFromUserId, GetUserThumbnailAsync, thumbnailType, thumbnailSize, UserOwnsGamePassAsync,
    PromptGamePassPurchase, PromptProductPurchase, PlayerOwnsAsset, GetProductInfo, infoType, GetRankInGroup,
    GetRoleInGroup, IsInGroup, groupId, SetCore, coreName, SetCoreGuiEnabled, coreGuiType, enabled, BindToRenderStep,
    name, priority, callback, UnbindFromRenderStep, BindAction, actionName, createTouchButton, UnbindAction,
    SetNetworkOwner, GetPartBoundsInBox, size, overlapParams, GetPartBoundsInRadius, radius, GetPartsInPart, part,
    Blockcast, Spherecast, WorldToViewportPoint, WorldToScreenPoint, worldPoint, ViewportPointToRay, ScreenPointToRay,
    depth, GetDataStore, GetOrderedDataStore, scope, SetAsync, key, value, UpdateAsync, transform, RemoveAsync,
    GetAsync, IncrementAsync, delta, JSONEncode, Emit, ChangeState, SetStateEnabled, EquipTool, tool, AddAccessory,
    accessory, ApplyDescription, description, GetTextSize, text, fontSize, font, frameSize, FilterStringAsync,
    PreloadAsync, contentIds, FindPartOnRayWithIgnoreList, ray, ignoreList, FindPartOnRay, ignoreDescendantsInstance,
    CreatePath, agentParameters, Teleport, placeId, TeleportAsync, players, teleportOptions, buffer, math, clamp, min,
    max, task, wait, duration, delay, spawn, defer, coroutine, wrap, create, string, format, formatString, Instance,
    new, CFrame, unpack, table, list, first, last, ipairs, error, require, moduleScript, pcall, xpcall, random, rad,
    degrees, deg, radians, sin, cos, tan, angle, atan2, pow, base, exponent, split, separator, find,
    r#match = "match", gmatch, pattern, gsub, replacement, len, lower, upper, sub, byte, reverse, remove, index,
    concat, sort, comparator, resume, close, status, cancel, thread, os, date, Vector3, z, Vector2, UDim2, xScale,
    xOffset, yScale, yOffset, fromScale, fromOffset, UDim, offset, Color3, fromRGB, red, green, blue, r, g, b,
    fromHSV, hue, saturation, Angles, fromEulerAnglesXYZ, fromOrientation, rx, ry, rz, lookAt, insert, maxn,
    TweenInfo, easingStyle, easingDirection, repeatCount, reverses, delayTime, NumberRange, Ray, Random, seed,
    NumberSequenceKeypoint, envelope, ColorSequenceKeypoint, color, fromstring, str, tostring, buf, readi8, readu8,
    readi16, readu16, readi32, readu32, readf32, readf64, readinteger, writei8, writeu8, writei16, writeu16, writei32,
    writeu32, writef32, writef64, writeinteger, readstring, writestring, readbits, bitOffset, bitCount, writebits,
    fill, copy, target, targetOffset, source, sourceOffset, ToOrientation, ToEulerAnglesYXZ, ToEulerAnglesXYZ,
    ToEulerAngles, ToHSV, ToAxisAngle, axis, GetComponents, components, r00, r01, r02, r10, r11, r12, r20, r21, r22,
    GetBoundingBox, viewportPoint, onScreen, screenPoint, FindPartOnRayWithWhitelist, normal, material, GetGuiInset,
    topLeftInset, bottomRightInset, thumbnail, isReady, start, finish, replaced, modf, whole, fraction, frexp,
    mantissa, success, result, toHSV, next, elapsed, now, Unequipped, RequiresHandle, GripPos, ToolTip, TriggerEnded,
    PromptShown, PromptHidden, ActionText, HoldDuration, MaxActivationDistance, MouseButton1Click, AutoButtonColor,
    button, PlaceholderText, CaptureFocus, ReleaseFocus, ClearTextOnFocus, WalkSpeed, HipHeight, JumpPower,
    JumpHeight, MoveDirection, FloorMaterial, UnequipTools, humanoid, HumanoidRootPart, PlayerGui, PlayerScripts,
    leaderstats, AssemblyLinearVelocity, AssemblyAngularVelocity, AssemblyMass, CanCollide, Anchored, BrickColor,
    PrimaryPart, GetExtentsSize, model, SoundId, PlaybackSpeed, TimeLength, PlaybackLoudness, sound, AnimationId,
    GetMarkerReachedSignal, GetTimeOfKeyframe, track, CanvasPosition, CanvasSize, AbsoluteCanvasSize,
    ScrollingEnabled, scrollingFrame, SpreadAngle, LockedToPart, FlipbookLayout, emitter, WorldPosition, WorldCFrame,
    WorldAxis, attachment, FilterType, FilterDescendantsInstances, FireServer, OnClientEvent, FireAllClients,
    remoteEvent, InvokeServer, remoteFunction, StudsOffset, StudsOffsetWorldSpace, Adornee, AlwaysOnTop, billboardGui,
    ToObjectSpace, ToWorldSpace, PointToObjectSpace, PointToWorldSpace, VectorToObjectSpace, VectorToWorldSpace,
    Inverse, toEulerAnglesYXZ, Orthonormalize, Dot, Cross, FuzzyEq, Angle, vector, Disconnect, connection, animator,
    GiveTask, maid, Computed, ForPairs, ForValues, ForKeys, Observer, deriveScope, Hydrate, Spring, Tween, innerScope,
    outerScope, RegisterType, RegisterCommand, RegisterHook, RegisterTypePrefix, RegisterTypeAlias,
    RegisterCommandsIn, RegisterTypesIn, registry, Play, Stop, Pause, Cancel, Resume, Connect, Once, Wait, Fire,
    Invoke, Create, Remove, GetMass, ClearAllChildren, GetPlayers, GetChildren, GetDescendants, GetPivot, Clone,
    Destroy, GetFullName, ScaleTo, GetTags, Text, Image, TextColor3, ImageColor3, BackgroundColor3,
    BackgroundTransparency, TextTransparency, ImageTransparency, ImageRectOffset, Visible, LayoutOrder, AbsoluteSize,
    AbsolutePosition, GroupTransparency, AnchorPoint, ZIndex, TextSize, TextStrokeTransparency, BorderSizePixel, Unit,
    Max, Min, Abs, Ceil, Floor, Sign, ToHex, number, Character, UserId, DisplayName, Keypoints, Archivable,
    Destroying, Humanoid, ClassName, Parent, Position, Size, Name, Transparency, Enabled, Color, Material,
    Orientation, Rotation, Velocity, Massless, CanQuery, CanTouch, UserInputType, UserInputState, KeyCode,
    RepeatCount, Reverses, Time, DelayTime, EasingStyle, EasingDirection, data, R, G, B, X, Y, Z, tweenInfo, seconds,
    New, Add, __index, step, limit, node, config, n, props, guiObject, r#fn = "fn", kind, ConnectParallel, goal,
    r#typeof = "typeof", r#type = "type", warn, Error, Warn, pairs, doCleanup, peek, __init, init, constructor,
    sequence, options, gui, items, object, t, __newindex, __eq, __lt, __le, __add, __sub, __mul, __div, __idiv, __mod,
    __pow, __concat, a, r#use = "use", i, k, item, Enum, _ENV, _G, _VERSION, assert, bit32, debug, game, getfenv,
    getmetatable, newproxy, UserSettings, userSettings, plugin, print, rawequal, rawget, rawlen, rawset, script, select, setfenv, setmetatable,
    shared, tonumber, utf8, workspace, List, array, Array, load, Load, import, Import, include, loadModule,
    LoadModule, getModule, GetModule, requireModule, loadLibrary, LoadLibrary, getController, GetController,
    getService, merge, deepMerge, shallowMerge, merged, clone, deepClone, shallowClone, deepCopy, shallowCopy, sorted,
    formatted, filter, filtered, map, mapped, parse, parsed, loaded, fetch, fetched, join, joined, trim, trimmed,
    round, rounded, clamped, lerped, reversed, shuffle, shuffled, flatten, flattened, encode, encoded, jSONEncode,
    jSONDecode, decoded, decode, serialize, serialized, deserialize, deserialized, compress, compressed, decompress,
    decompressed, normalize, normalized, resolve, resolved, instantiate, wrapped, unwrap, unwrapped, hash, compute,
    computed, calculate, calculated, sum, measure, measured, sample, convert, converted, scaled, rotate, rotated,
    translate, translated, transformed, interpolate, interpolated, smooth, smoothed, snap, snapped, mix, mixed, blend,
    blended, invert, inverted, escape, escaped, unescape, unescaped, pad, padded, combine, combined, reduce, reduced,
    aggregate, aggregated, extend, extended, choose, chosen, tween, spring, diff, on, update, stepped, tick,
    heartbeat, render, animate, simulate, to, ease, easing, bezier, quad, cubic, quart, quint, sine, expo, circ,
    elastic, bounce, back, linear, quadratic, quartic, quintic, exponential, circular, timer, clock, accumulator,
    accumulated, age, get, ensure, build, make, add, read, generate, request, query, pick, derive, extract, collect,
    gather, lookup, search, detect, determine, evaluate, allocate, register, compose, open, acquire, obtain, retrieve,
    r#as = "as", expect, calc, invoke, fire, destroy, set, apply, play, stop, pause, connect, disconnect, clear,
    reset, save, send, emit, unregister, bind, unbind, call, run, initialize, push, pop, append, prepend, attach,
    detach, r#move = "move", show, hide, toggle, enable, disable, kick, ban, teleport, log, put, delete, dispose,
    cleanup, clean, notify, dispatch, trigger, listen, subscribe, unsubscribe, mount, unmount, refresh, reload, flush,
    advance, execute, exec, perform, process, handle, once, r#await = "await", r#yield = "yield", suspend, throw,
    raise, check, verify, test, r#try = "try", catch, finally, schedule, queue, enqueue, dequeue, publish, broadcast,
    replicate, sync, change, modify, mutate, configure, setup, install, uninstall, write, seek, scan, walk, visit,
    iterate, r#loop = "loop", retry, abort, exit, quit, kill, respawn, restore, backup, store, focus, blur, deselect,
    highlight, draw, paint, erase, validate, sanitize, bump, increment, decrement, accumulate, watch, observe, poll,
    ping, post, patch, destruct, construct, release, lock, unlock, grant, revoke, give, take, drop, equip, unequip,
    cast, reject, fulfill, complete, begin, activate, deactivate, trace, prepare, invalidate, mark, unmark, untag,
    swap, exchange, replace, assign, reconcile, consume, produce, dump, eval, tokenize, sign, band, bor, bxor, bnot,
    btest, shl, shr, lshift, rshift, arshift, lrotate, rrotate, mul, div, idiv, r#mod = "mod", neg, eq, ne, lt, le,
    gt, ge, cmp, ctz, clz, BasePart, Part, MeshPart, UnionOperation, Script, LocalScript, GuiButton, TextButton,
    ImageButton, TextLabel, label, ImageLabel, image, ParticleEmitter, PointLight, SpotLight, SurfaceLight, light,
    ModuleScript, BaseScript, Beam, Trail, effect, GuiObject, Frame, ScrollingFrame, TS, args, Magnitude, magnitude,
    unit, distance, Value, parentModule, module, current, floor, ceil, abs, absolute, freeze, frozen, sqrt,
    randomValue, typeName, metatable, running, pack, traceback, useRef, createRef, r#ref = "ref", useContext, scoped,
    Get, lookAlong, char, context, zero, one, identity, huge, empty, none, default, raycastResult, Give,
    pointToObjectSpace, localPoint, pointToWorldSpace, vectorToObjectSpace, localVector, vectorToWorldSpace,
    worldVector, toObjectSpace, localCFrame, toWorldSpace, worldCFrame, GetServerTimeNow, dot, cross, Split, Data,
    GetAttributeChangedSignal, TweenService, remainder, dx, dy, dz, timeLeft, UnixTimestamp, UnixTimestampMillis,
    DateTime, has, midpoint, half, midpointX, midpointY, midpointZ, modules, packages, library, common,
    replicatedStorage, src, client, server, main, frame, container, holder, wrapper, folder, root, ui, useState,
    setState, flag, lastTime, startTime, METATABLE, Package, hours, minutes, days, deltaTime, pos, found, debounce, j,
    previous, this, prev, keys, class, createElement, children, connections, values, entries, valuesByKey, v, p, __call, __tostring,
    __len, __iter, __unm, __close, getDerivedStateFromProps, validateProps, Module,
    endTime, progress, Promise, promise, named, instances, andThen, useBinding, useMemo, useCallback, out, amplitude, period, overshoot, remaining, interval, Default, NextNumber, NextInteger, IsKeyDown, IsMouseButtonPressed,
    QueryDescendants, keyCode, userInputType, selector, Elapsed, findWhere, findIndex,
    findLast, forEach, each, some, every, any, all, flatMap, filterMap, partition, Filter, Map, ForEach, Each, Some,
    Every, Any, All, Find, FindIndex, Partition, onCancel, toEulerAnglesXYZ, LocalPlayer, localPlayer, PlaySound,
    playSound, assetIds, title, caption, suffix, prefix, price, visible, handler, userdata, ColorSequence,
    NumberSequence, Rate, Drag, AssemblyCenterOfMass, Width0, Width1, CurveSize0, CurveSize1, beam, C0, C1, joint,
    Acceleration, Brightness, EmissionDirection, Lifetime, LightEmission, LightInfluence, RotSpeed, Speed,
    Squash, Texture, TimeScale, VelocityInheritance, VelocitySpread, ZOffset, WindAffectsDrag, Shape, ShapeStyle,
    ShapeInOut, ShapePartial, FlipbookMode, FlipbookFramerate, FlipbookStartRandom, Attachment0, Attachment1,
    FaceCamera, Segments, TextureLength, TextureMode, TextureSpeed, Part0, Part1, Active, Transform, MaxVelocity,
    CurrentAngle, DesiredAngle, Range, Face,
    vector2, vector3, udim, done, changed, black, white, yellow, length, dict, functions, proxy, invokeServer, bits, difference, ratio, product, response, entry, maxDistance, counts,
    ARG, Arg, DATA, INDEX, ITEM, Index, Item, KEY, Key, RESULT, Result, TYPE, Type, VAL, VALUE, Val, arg, val,
}

/// Whether a word is no name.
pub(super) const fn keyword(word: Word) -> bool {
    and.0 <= word.0 && word.0 <= r#while.0
}
