//! What Luau and Roblox document: how the arguments of their functions and the
//! results of a call are called. A script can hide any of these functions, so
//! the words only name; nothing is concluded from them.

/// What an event passes to the function connected to it; `""` where the word
/// would say too much. Overloaded events (`Changed`, `OnClientEvent`) are not here.
pub(super) fn event_parameters(event: &str) -> &'static [&'static str] {
    match event {
        "Heartbeat" | "RenderStepped" | "PreSimulation" | "PostSimulation" | "PreRender"
        | "PreAnimation" => &["dt"],
        "Stepped" => &["time", "dt"],
        "InputBegan" | "InputEnded" | "InputChanged" => &["input", "gameProcessed"],
        "ChildAdded" | "ChildRemoved" => &["child"],
        "DescendantAdded" | "DescendantRemoving" => &["descendant"],
        "AncestryChanged" => &["", "parent"],
        "CharacterAdded" | "CharacterRemoving" | "CharacterAppearanceLoaded" => &["character"],
        "PlayerAdded" | "PlayerRemoving" => &["player"],
        "Triggered" => &["player"],
        "PromptTriggered" => &["prompt", "player"],
        "Touched" | "TouchEnded" => &["otherPart"],
        // A remote's first argument on the server is who fired it.
        "OnServerEvent" => &["player"],
        "Seated" => &["active", "seatPart"],
        "Jumping" | "FreeFalling" | "GettingUp" | "Ragdoll" | "PlatformStanding" | "FallingDown" => &["active"],
        "Running" | "Climbing" | "Swimming" => &["speed"],
        "StateChanged" => &["oldState", "newState"],
        "HealthChanged" => &["health"],
        "MoveToFinished" => &["reached"],
        "AnimationPlayed" => &["animationTrack"],
        "KeyframeReached" => &["keyframeName"],
        "GamepadConnected" | "GamepadDisconnected" => &["gamepad"],
        "LastInputTypeChanged" => &["lastInputType"],
        "FocusLost" => &["enterPressed", "inputObject"],
        "TouchPinch" => &["touchPositions", "scale", "velocity", "state", "gameProcessed"],
        "TouchPan" => &["touchPositions", "totalTranslation", "velocity", "state", "gameProcessed"],
        "TouchTap" => &["touchPositions", "gameProcessed"],
        "MessageOut" => &["message", "messageType"],
        "AttributeChanged" => &["attribute"],
        "Chatted" => &["message", "recipient"],
        "MouseEnter" | "MouseLeave" | "MouseMoved" | "MouseButton1Down" | "MouseButton1Up" | "MouseButton2Down"
        | "MouseButton2Up" | "MouseWheelForward" | "MouseWheelBackward" => &["x", "y"],
        "Activated" => &["inputObject", "clickCount"],
        "TextBoxFocused" | "TextBoxFocusReleased" => &["textBox"],
        "PromptPurchaseFinished" => &["player", "assetId", "isPurchased"],
        "PromptGamePassPurchaseFinished" => &["player", "gamePassId", "wasPurchased"],
        "PromptProductPurchaseFinished" => &["userId", "productId", "isPurchased"],
        "Equipped" => &["mouse"],
        "PlayerMembershipChanged" => &["player"],
        _ => &[],
    }
}

/// The same for a signal a method gives.
pub(super) fn signal_parameters(method: &str) -> &'static [&'static str] {
    match method {
        "GetInstanceAddedSignal" | "GetInstanceRemovedSignal" => &["instance"],
        _ => &[],
    }
}

/// The role of each argument of a method, by its name and how many arguments
/// the call passes. Names other classes use for something else are left out.
pub(super) fn method_arguments(method: &str, count: usize) -> &'static [&'static str] {
    match (method, count) {
        ("FindFirstChild", 1) | ("WaitForChild", 1) => &["childName"],
        ("GetAttribute", 1) => &["attributeName"],
        ("FireClient" | "InvokeClient", _) => &["player"],
        ("GetPlayerFromCharacter", _) => &["character"],
        ("IsDescendantOf", _) => &["ancestor"],
        ("IsAncestorOf", _) => &["descendant"],
        ("LoadAnimation", _) => &["animation"],
        ("PivotTo" | "SetPrimaryPartCFrame", _) => &["cframe"],
        ("MoveTo", _) => &["position"],
        ("IsA" | "FindFirstChildOfClass" | "FindFirstChildWhichIsA" | "FindFirstAncestorOfClass"
            | "FindFirstAncestorWhichIsA", _) => &["className"],
        ("GetPropertyChangedSignal", _) => &["propertyName"],
        ("FindFirstAncestor", _) => &["ancestorName"],
        ("GetService", _) => &["serviceName"],
        ("JSONDecode", _) => &["json"],
        ("HasTag" | "AddTag" | "RemoveTag", 1) => &["tag"],
        // The method of an instance, and the one of CollectionService.
        ("HasTag" | "AddTag" | "RemoveTag", 2) => &["instance", "tag"],
        ("GetTagged", _) => &["tag"],
        ("Raycast", _) => &["origin", "direction", "raycastParams"],
        ("BulkMoveTo", _) => &["parts", "cframes"],
        ("Lerp" | "lerp", 2) => &["", "alpha"],
        ("TakeDamage", 1) => &["amount"],
        ("rep", 1) => &["count"],
        ("Kick", 1) => &["message"],
        ("AdjustSpeed", 1) => &["speed"],
        ("AdjustWeight", _) => &["weight", "fadeTime"],
        ("WaitForChild", 2) => &["childName", "timeout"],
        ("FindFirstChild", 2) => &["childName", "recursive"],
        ("SetAttribute", 2) => &["attributeName", ""],
        ("AddItem", 2) => &["", "lifetime"],
        ("ApplyImpulse" | "ApplyAngularImpulse", 1) => &["impulse"],
        ("GetPlayerByUserId" | "GetNameFromUserIdAsync" | "GetHumanoidDescriptionFromUserId", 1) => &["userId"],
        ("GetUserThumbnailAsync", 3) => &["userId", "thumbnailType", "thumbnailSize"],
        ("UserOwnsGamePassAsync", 2) => &["userId", "gamePassId"],
        ("PromptGamePassPurchase", 2) => &["player", "gamePassId"],
        ("PromptProductPurchase", _) => &["player", "productId"],
        ("PlayerOwnsAsset", 2) => &["player", "assetId"],
        ("GetProductInfo", _) => &["assetId", "infoType"],
        ("GetRankInGroup" | "GetRoleInGroup" | "IsInGroup", 1) => &["groupId"],
        ("SetCore", 2) => &["coreName", ""],
        ("SetCoreGuiEnabled", 2) => &["coreGuiType", "enabled"],
        ("BindToRenderStep", 3) => &["name", "priority", "callback"],
        ("UnbindFromRenderStep", 1) => &["name"],
        ("BindAction", _) => &["actionName", "callback", "createTouchButton"],
        ("UnbindAction", 1) => &["actionName"],
        ("SetNetworkOwner", 1) => &["player"],
        ("GetPartBoundsInBox", _) => &["cframe", "size", "overlapParams"],
        ("GetPartBoundsInRadius", _) => &["position", "radius", "overlapParams"],
        ("GetPartsInPart", _) => &["part", "overlapParams"],
        ("Blockcast", _) => &["cframe", "size", "direction", "raycastParams"],
        ("Spherecast", _) => &["position", "radius", "direction", "raycastParams"],
        ("WorldToViewportPoint" | "WorldToScreenPoint", 1) => &["worldPoint"],
        ("ViewportPointToRay" | "ScreenPointToRay", _) => &["x", "y", "depth"],
        ("GetDataStore" | "GetOrderedDataStore", _) => &["name", "scope"],
        ("SetAsync", _) => &["key", "value"],
        ("UpdateAsync", 2) => &["key", "transform"],
        ("RemoveAsync" | "GetAsync", 1) => &["key"],
        ("IncrementAsync", _) => &["key", "delta"],
        ("JSONEncode", 1) => &["value"],
        ("Emit", 1) => &["count"],
        ("ChangeState", 1) => &["state"],
        ("SetStateEnabled", 2) => &["state", "enabled"],
        ("EquipTool", 1) => &["tool"],
        ("AddAccessory", 1) => &["accessory"],
        ("ApplyDescription", 1) => &["description"],
        ("GetTextSize", 4) => &["text", "fontSize", "font", "frameSize"],
        ("FilterStringAsync", _) => &["text", "userId"],
        ("PreloadAsync", _) => &["contentIds", "callback"],
        ("FindPartOnRayWithIgnoreList", _) => &["ray", "ignoreList"],
        ("FindPartOnRay", _) => &["ray", "ignoreDescendantsInstance"],
        ("CreatePath", 1) => &["agentParameters"],
        ("Teleport", _) => &["placeId", "player"],
        ("TeleportAsync", _) => &["placeId", "players", "teleportOptions"],
        _ => &[],
    }
}

/// The same for a library or a Roblox type; `""` is no library.
pub(super) fn library_arguments(library: &str, member: &str, count: usize) -> &'static [&'static str] {
    match (library, member, count) {
        ("buffer", ..) => buffer_arguments(member),
        ("math", "clamp", _) => &["value", "min", "max"],
        ("task", "wait", _) => &["duration"],
        ("task", "delay", _) => &["duration", "callback"],
        ("task", "spawn" | "defer", _) | ("coroutine", "wrap" | "create", _) => &["callback"],
        ("string", "format", _) => &["formatString"],
        ("Instance", "new", _) => &["className", "parent"],
        ("CFrame", "new", 1) => &["position"],
        ("", "unpack", 3) | ("table", "unpack", 3) => &["list", "first", "last"],
        ("", "ipairs" | "unpack", _) => &["list"],
        ("", "error", _) => &["message"],
        ("", "require", _) => &["moduleScript"],
        ("", "pcall" | "xpcall", _) => &["callback"],
        ("math", "random", 2) => &["min", "max"],
        ("math", "rad", 1) => &["degrees"],
        ("math", "deg", 1) => &["radians"],
        ("math", "sin" | "cos" | "tan", 1) => &["angle"],
        ("math", "atan2", 2) => &["y", "x"],
        ("math", "pow", 2) => &["base", "exponent"],
        ("string", "rep", 2) => &["text", "count"],
        ("string", "split", _) => &["text", "separator"],
        ("string", "find" | "match" | "gmatch", _) => &["text", "pattern"],
        ("string", "gsub", _) => &["text", "pattern", "replacement"],
        ("string", "len" | "lower" | "upper" | "sub" | "byte" | "reverse", _) => &["text"],
        ("table", "remove", 2) => &["list", "index"],
        ("table", "concat", 2) => &["list", "separator"],
        ("table", "sort", 2) => &["list", "comparator"],
        ("table", "create", _) => &["count"],
        ("coroutine", "resume" | "close" | "status", _) | ("task", "cancel", _) => &["thread"],
        ("os", "date", 2) => &["format", "time"],
        ("Vector3", "new", 3) | ("CFrame", "new", 3) => &["x", "y", "z"],
        ("Vector2", "new", 2) => &["x", "y"],
        ("UDim2", "new", 4) => &["xScale", "xOffset", "yScale", "yOffset"],
        ("UDim2", "fromScale", 2) => &["xScale", "yScale"],
        ("UDim2", "fromOffset", 2) => &["xOffset", "yOffset"],
        ("UDim", "new", 2) => &["scale", "offset"],
        ("Color3", "fromRGB", 3) => &["red", "green", "blue"],
        ("Color3", "new", 3) => &["r", "g", "b"],
        ("Color3", "fromHSV", 3) => &["hue", "saturation", "value"],
        ("CFrame", "Angles" | "fromEulerAnglesXYZ" | "fromOrientation", 3) => &["rx", "ry", "rz"],
        ("CFrame", "lookAt", _) => &["position", "target"],
        // `table.clear` and `table.freeze` take a dictionary just as well.
        ("table", "insert" | "remove" | "sort" | "concat" | "unpack" | "find" | "maxn", _) => &["list"],
        ("TweenInfo", "new", _) => {
            &["duration", "easingStyle", "easingDirection", "repeatCount", "reverses", "delayTime"]
        }
        ("NumberRange", "new", 2) => &["min", "max"],
        ("Ray", "new", 2) => &["origin", "direction"],
        ("Random", "new", 1) => &["seed"],
        ("NumberSequenceKeypoint", "new", _) => &["time", "value", "envelope"],
        ("ColorSequenceKeypoint", "new", 2) => &["time", "color"],
        _ => &[],
    }
}

fn buffer_arguments(member: &str) -> &'static [&'static str] {
    match member {
        "create" => &["size"],
        "fromstring" => &["str"],
        "len" | "tostring" => &["buf"],
        "readi8" | "readu8" | "readi16" | "readu16" | "readi32" | "readu32"
        | "readf32" | "readf64" | "readinteger" => &["buf", "offset"],
        "writei8" | "writeu8" | "writei16" | "writeu16" | "writei32" | "writeu32"
        | "writef32" | "writef64" | "writeinteger" => &["buf", "offset", "value"],
        "readstring" => &["buf", "offset", "count"],
        "writestring" => &["buf", "offset", "str", "count"],
        "readbits" => &["buf", "bitOffset", "bitCount"],
        "writebits" => &["buf", "bitOffset", "bitCount", "value"],
        "fill" => &["buf", "offset", "value", "count"],
        "copy" => &["target", "targetOffset", "source", "sourceOffset", "count"],
        _ => &[],
    }
}

/// What a method with several results gives.
pub(super) fn method_results(method: &str) -> &'static [&'static str] {
    match method {
        "ToOrientation" | "ToEulerAnglesYXZ" | "ToEulerAnglesXYZ" | "ToEulerAngles" => &["rx", "ry", "rz"],
        "ToHSV" => &["hue", "saturation", "value"],
        "ToAxisAngle" => &["axis", "angle"],
        "GetComponents" | "components" => {
            &["x", "y", "z", "r00", "r01", "r02", "r10", "r11", "r12", "r20", "r21", "r22"]
        }
        "GetBoundingBox" => &["cframe", "size"],
        "WorldToViewportPoint" => &["viewportPoint", "onScreen"],
        "WorldToScreenPoint" => &["screenPoint", "onScreen"],
        "FindPartOnRay" | "FindPartOnRayWithIgnoreList" | "FindPartOnRayWithWhitelist" => {
            &["part", "position", "normal", "material"]
        }
        "GetGuiInset" => &["topLeftInset", "bottomRightInset"],
        "GetUserThumbnailAsync" => &["thumbnail", "isReady"],
        "find" => &["start", "finish", "match", "match", "match"],
        // One for each part of the pattern in parentheses.
        "match" => &["match", "match", "match", "match", "match", "match"],
        "gsub" => &["replaced", "count"],
        _ => &[],
    }
}

/// What a function with several results gives; `""` is no library.
pub(super) fn library_results(library: &str, member: &str) -> &'static [&'static str] {
    match (library, member) {
        ("string", "find") => &["start", "finish", "match", "match", "match"],
        ("string", "match") => &["match", "match", "match", "match", "match", "match"],
        ("string", "gsub") => &["replaced", "count"],
        ("math", "modf") => &["whole", "fraction"],
        ("math", "frexp") => &["mantissa", "exponent"],
        ("coroutine", "resume") => &["success", "result"],
        ("Color3", "toHSV") => &["hue", "saturation", "value"],
        ("", "next") => &["key", "value"],
        // The old `wait` gives the time waited, then the time it is.
        ("", "wait") => &["elapsed", "now"],
        _ => &[],
    }
}

/// What only one class of Roblox has: what everybody calls one of these.
pub(super) fn owner(member: &str) -> Option<&'static str> {
    Some(match member {
        "Equipped" | "Unequipped" | "RequiresHandle" | "GripPos" | "ToolTip" => "tool",
        "Triggered" | "TriggerEnded" | "PromptShown" | "PromptHidden" | "ActionText" | "HoldDuration"
        | "MaxActivationDistance" => "prompt",
        "MouseButton1Click" | "MouseButton1Down" | "MouseButton1Up" | "AutoButtonColor" => "button",
        "FocusLost" | "PlaceholderText" | "CaptureFocus" | "ReleaseFocus" | "ClearTextOnFocus" => "textBox",
        "WalkSpeed" | "HipHeight" | "JumpPower" | "JumpHeight" | "MoveDirection" | "FloorMaterial" | "MoveToFinished"
        | "ChangeState" | "SetStateEnabled" | "EquipTool" | "UnequipTools" => "humanoid",
        "HumanoidRootPart" => "character",
        "CharacterAdded" | "CharacterRemoving" | "PlayerGui" | "PlayerScripts" | "leaderstats" => "player",
        "AssemblyLinearVelocity" | "AssemblyAngularVelocity" | "AssemblyMass" | "TouchEnded" | "CanCollide" | "Anchored"
        | "SetNetworkOwner" | "ApplyImpulse" | "BrickColor" => "part",
        "PrimaryPart" | "SetPrimaryPartCFrame" | "GetExtentsSize" => "model",
        "SoundId" | "PlaybackSpeed" | "TimeLength" | "PlaybackLoudness" => "sound",
        "AnimationId" => "animation",
        "KeyframeReached" | "AdjustSpeed" | "AdjustWeight" | "GetMarkerReachedSignal" | "GetTimeOfKeyframe" => "track",
        "CanvasPosition" | "CanvasSize" | "AbsoluteCanvasSize" | "ScrollingEnabled" => "scrollingFrame",
        "SpreadAngle" | "LockedToPart" | "FlipbookLayout" => "emitter",
        "WorldPosition" | "WorldCFrame" | "WorldAxis" => "attachment",
        "FilterType" | "FilterDescendantsInstances" => "raycastParams",
        "FireServer" | "OnClientEvent" | "FireAllClients" | "FireClient" => "remoteEvent",
        "InvokeServer" | "InvokeClient" => "remoteFunction",
        "StudsOffset" | "StudsOffsetWorldSpace" | "Adornee" | "AlwaysOnTop" => "billboardGui",
        _ => return None,
    })
}

/// What only one kind of thing has a method for: its name, and how sure.
pub(super) fn receiver(method: &str) -> Option<(&'static str, u8)> {
    Some(match method {
        "ToObjectSpace" | "ToWorldSpace" | "PointToObjectSpace" | "PointToWorldSpace" | "VectorToObjectSpace"
        | "VectorToWorldSpace" | "Inverse" | "GetComponents" | "ToEulerAnglesXYZ" | "ToEulerAnglesYXZ"
        | "toEulerAnglesYXZ" | "ToAxisAngle" | "ToOrientation" | "Orthonormalize" => ("cframe", 45),
        "Dot" | "Cross" | "FuzzyEq" | "Angle" => ("vector", 41),
        "Disconnect" => ("connection", 45),
        "LoadAnimation" => ("animator", 42),
        "GiveTask" => ("maid", 41),
        "Computed" | "ForPairs" | "ForValues" | "ForKeys" | "Observer" | "deriveScope" | "Hydrate" | "Spring"
        | "Tween" => ("scope", 50),
        "innerScope" => ("outerScope", 51),
        "RegisterType" | "RegisterCommand" | "RegisterHook" | "RegisterTypePrefix" | "RegisterTypeAlias"
        | "RegisterCommandsIn" | "RegisterTypesIn" => ("registry", 45),
        _ => return None,
    })
}

/// Methods Roblox has on some class or other.
pub(super) fn of_roblox(method: &str) -> bool {
    of_instance(method)
        || matches!(method, "Emit" | "Play" | "Stop" | "Pause" | "Cancel" | "Resume" | "Connect" | "Once" | "Wait"
            | "Disconnect" | "Fire" | "FireServer" | "FireClient" | "FireAllClients" | "InvokeServer" | "Invoke"
            | "MoveTo" | "TakeDamage" | "LoadAnimation" | "Create" | "Raycast" | "Kick" | "Remove" | "GetMass"
            | "ClearAllChildren" | "Lerp" | "Dot" | "Cross" | "Inverse" | "GetPlayers" | "GetTagged")
}

/// Methods every Instance has.
pub(super) fn of_instance(method: &str) -> bool {
    matches!(method, "FindFirstChild" | "FindFirstChildOfClass" | "FindFirstChildWhichIsA" | "FindFirstAncestor"
        | "WaitForChild" | "GetChildren" | "GetDescendants" | "GetPivot" | "PivotTo" | "Clone" | "Destroy"
        | "GetAttribute" | "SetAttribute" | "GetFullName" | "IsDescendantOf" | "ScaleTo" | "GetBoundingBox" | "IsA"
        | "HasTag" | "AddTag" | "RemoveTag" | "GetTags" | "IsAncestorOf" | "GetPropertyChangedSignal"
        | "FindFirstAncestorOfClass" | "FindFirstAncestorWhichIsA")
}

/// Properties and events only things drawn on a screen have.
pub(super) fn on_screen(field: &str) -> bool {
    matches!(field, "Text" | "Image" | "TextColor3" | "ImageColor3" | "BackgroundColor3" | "BackgroundTransparency"
        | "TextTransparency" | "ImageTransparency" | "ImageRectOffset" | "Visible" | "LayoutOrder" | "AbsoluteSize"
        | "AbsolutePosition" | "CanvasPosition" | "CanvasSize" | "AutoButtonColor" | "GroupTransparency" | "AnchorPoint"
        | "MouseButton1Click" | "MouseButton1Down" | "MouseButton1Up" | "Activated" | "ZIndex" | "PlaceholderText"
        | "TextSize" | "TextStrokeTransparency" | "BorderSizePixel")
}

pub(super) fn of_string(method: &str) -> bool {
    matches!(method, "sub" | "gsub" | "gmatch" | "match" | "find" | "lower" | "upper" | "split" | "rep" | "byte" | "len"
        | "format")
}

/// Methods of the value types of Roblox: what has them is a value, no object.
pub(super) fn of_value(method: &str) -> bool {
    matches!(method, "Lerp" | "Dot" | "Cross" | "Unit" | "FuzzyEq" | "Angle" | "Max" | "Min" | "Abs" | "Ceil" | "Floor"
        | "Sign" | "ToObjectSpace" | "ToWorldSpace" | "PointToObjectSpace" | "PointToWorldSpace"
        | "VectorToObjectSpace" | "VectorToWorldSpace" | "Inverse" | "GetComponents" | "ToEulerAnglesXYZ"
        | "ToEulerAnglesYXZ" | "ToAxisAngle" | "ToOrientation" | "Orthonormalize" | "ToHSV" | "ToHex")
}
