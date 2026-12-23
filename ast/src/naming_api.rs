//! Versioned naming hints, deliberately incapable of expressing effect facts.
//! A syntactic library name can be rebound. These roles never resolve runtime
//! callees, authorize inlining, establish types, or promise that a call is total.

pub const VERSION: &str = "luau-buffer-roles-v1";
pub const COMPILER_COMMIT: &str = "c2ec0d4e5ca50796ba174a7565298f59aa572268";
pub const SOURCE_PATH: &str = "VM/src/lbuflib.cpp";

pub fn buffer_arguments(member: &str) -> &'static [&'static str] {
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

/// Version of the curated Roblox role table, not an engine/API release number.
pub const ROBLOX_VERSION: &str = "roblox-event-roles-v1";
pub const ROBLOX_SOURCE: &str = "https://create.roblox.com/docs/reference/engine/classes";

/// Ordered parameter names for a Roblox event's `:Connect` callback. A `None`
/// slot keeps the param's default name. Only conservative, well-known signatures
/// are listed; overloaded/arbitrary ones (`Changed`, `OnClientEvent`, ...) are
/// intentionally absent so we never invent a misleading name.
pub fn roblox_event_parameters(event: &str) -> Option<&'static [Option<&'static str>]> {
    Some(match event {
        "Heartbeat" | "RenderStepped" | "PreSimulation" | "PostSimulation" | "PreRender"
        | "PreAnimation" => &[Some("dt")],
        "Stepped" => &[Some("time"), Some("dt")],
        "InputBegan" | "InputEnded" | "InputChanged" => &[Some("input"), Some("gameProcessed")],
        "ChildAdded" | "ChildRemoved" => &[Some("child")],
        "DescendantAdded" | "DescendantRemoving" => &[Some("descendant")],
        "AncestryChanged" => &[None, Some("parent")],
        "CharacterAdded" | "CharacterRemoving" | "CharacterAppearanceLoaded" => {
            &[Some("character")]
        }
        "PlayerAdded" | "PlayerRemoving" => &[Some("player")],
        "Triggered" => &[Some("player")],
        "PromptTriggered" => &[Some("prompt"), Some("player")],
        "Touched" | "TouchEnded" => &[Some("otherPart")],
        // A remote's first argument on the server is who fired it.
        "OnServerEvent" => &[Some("player")],
        "Seated" => &[Some("active"), Some("seatPart")],
        "Jumping" | "FreeFalling" | "GettingUp" | "Ragdoll" | "PlatformStanding" | "FallingDown" => &[Some("active")],
        "Running" | "Climbing" | "Swimming" => &[Some("speed")],
        "StateChanged" => &[Some("oldState"), Some("newState")],
        "HealthChanged" => &[Some("health")],
        "MoveToFinished" => &[Some("reached")],
        "AnimationPlayed" => &[Some("animationTrack")],
        "KeyframeReached" => &[Some("keyframeName")],
        "GamepadConnected" | "GamepadDisconnected" => &[Some("gamepad")],
        "LastInputTypeChanged" => &[Some("lastInputType")],
        "FocusLost" => &[Some("enterPressed"), Some("inputObject")],
        "TouchPinch" => &[Some("touchPositions"), Some("scale"), Some("velocity"), Some("state"), Some("gameProcessed")],
        "TouchPan" => &[Some("touchPositions"), Some("totalTranslation"), Some("velocity"), Some("state"), Some("gameProcessed")],
        "TouchTap" => &[Some("touchPositions"), Some("gameProcessed")],
        "MessageOut" => &[Some("message"), Some("messageType")],
        "AttributeChanged" => &[Some("attribute")],
        "Chatted" => &[Some("message"), Some("recipient")],
        "MouseEnter" | "MouseLeave" | "MouseMoved" | "MouseButton1Down" | "MouseButton1Up" | "MouseButton2Down"
        | "MouseButton2Up" | "MouseWheelForward" | "MouseWheelBackward" => &[Some("x"), Some("y")],
        "Activated" => &[Some("inputObject"), Some("clickCount")],
        "TextBoxFocused" | "TextBoxFocusReleased" => &[Some("textBox")],
        "PromptPurchaseFinished" => &[Some("player"), Some("assetId"), Some("isPurchased")],
        "PromptGamePassPurchaseFinished" => &[Some("player"), Some("gamePassId"), Some("wasPurchased")],
        "PromptProductPurchaseFinished" => &[Some("userId"), Some("productId"), Some("isPurchased")],
        "Equipped" => &[Some("mouse")],
        "PlayerMembershipChanged" => &[Some("player")],
        _ => return None,
    })
}

/// [`roblox_event_parameters`] for a signal a method call gives
/// (`CollectionService:GetInstanceAddedSignal(tag):Connect(...)`).
pub fn roblox_signal_parameters(method: &str) -> Option<&'static [Option<&'static str>]> {
    Some(match method {
        "GetInstanceAddedSignal" | "GetInstanceRemovedSignal" => &[Some("instance")],
        _ => return None,
    })
}

/// The documented role of each argument of a Roblox method, by its name and
/// how many arguments the call passes; `""` where an argument has none worth
/// a name. Methods whose name other classes use for something else are left
/// out, or told apart by their arity.
pub fn roblox_method_arguments(method: &str, count: usize) -> &'static [&'static str] {
    match (method, count) {
        ("Lerp" | "lerp", 2) => &["", "alpha"],
        ("TakeDamage", 1) => &["amount"],
        ("Kick", 1) => &["message"],
        ("AdjustSpeed", 1) => &["speed"],
        ("AdjustWeight", _) => &["weight", "fadeTime"],
        ("WaitForChild", 2) => &["", "timeout"],
        ("FindFirstChild", 2) => &["", "recursive"],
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

/// [`roblox_method_arguments`] for the functions of a library or a Roblox
/// type (`math.random(min, max)`, `Color3.fromRGB(red, green, blue)`).
pub fn library_arguments(library: &str, member: &str, count: usize) -> &'static [&'static str] {
    match (library, member, count) {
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
        ("CFrame", "lookAt", _) => &["at", "lookAt"],
        ("TweenInfo", "new", _) => &["duration", "easingStyle", "easingDirection", "repeatCount", "reverses", "delayTime"],
        ("NumberRange", "new", 2) => &["min", "max"],
        ("Ray", "new", 2) => &["origin", "direction"],
        ("Random", "new", 1) => &["seed"],
        ("NumberSequenceKeypoint", "new", _) => &["time", "value", "envelope"],
        ("ColorSequenceKeypoint", "new", 2) => &["time", "color"],
        _ => &[],
    }
}

/// What a method returning several values returns, as Roblox documents
/// them; the string methods by their library's names (`text:find(..)`).
pub fn roblox_method_results(method: &str) -> &'static [&'static str] {
    match method {
        "ToOrientation" | "ToEulerAnglesYXZ" | "ToEulerAnglesXYZ" | "ToEulerAngles" => &["rx", "ry", "rz"],
        "ToHSV" => &["hue", "saturation", "value"],
        "ToAxisAngle" => &["axis", "angle"],
        "GetComponents" | "components" => &["x", "y", "z", "r00", "r01", "r02", "r10", "r11", "r12", "r20", "r21", "r22"],
        "GetBoundingBox" => &["cframe", "size"],
        "WorldToViewportPoint" => &["viewportPoint", "onScreen"],
        "WorldToScreenPoint" => &["screenPoint", "onScreen"],
        "FindPartOnRay" | "FindPartOnRayWithIgnoreList" | "FindPartOnRayWithWhitelist" => &["part", "position", "normal", "material"],
        "GetGuiInset" => &["topLeftInset", "bottomRightInset"],
        "GetUserThumbnailAsync" => &["thumbnail", "isReady"],
        "find" => &["start", "finish"],
        "gsub" => &["replaced", "count"],
        _ => &[],
    }
}

/// What a library function returning several values returns.
pub fn library_results(library: Option<&str>, member: &str) -> &'static [&'static str] {
    match (library, member) {
        (Some("string"), "find") => &["start", "finish"],
        (Some("string"), "gsub") => &["replaced", "count"],
        (Some("math"), "modf") => &["whole", "fraction"],
        (Some("math"), "frexp") => &["mantissa", "exponent"],
        (Some("coroutine"), "resume") => &["success", "result"],
        (Some("Color3"), "toHSV") => &["hue", "saturation", "value"],
        (None, "next") => &["key", "value"],
        // The old `wait` gives the time waited, then the time it is.
        (None, "wait") => &["elapsed", "now"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_api_members_and_bit_positions() {
        assert_eq!(buffer_arguments("readbits"), ["buf", "bitOffset", "bitCount"]);
        assert_eq!(buffer_arguments("writebits")[3], "value");
        assert_eq!(buffer_arguments("copy")[2], "source");
        assert!(buffer_arguments("readCustom").is_empty());
        assert!(buffer_arguments("Readu32").is_empty());
        assert_eq!(roblox_event_parameters("CharacterAdded"), Some([Some("character")].as_slice()));
        assert_eq!(roblox_event_parameters("AncestryChanged"), Some([None, Some("parent")].as_slice()));
        assert!(roblox_event_parameters("OnClientEvent").is_none());
        assert!(roblox_event_parameters("Changed").is_none());
        assert!(roblox_event_parameters("characterAdded").is_none());
        assert_eq!(roblox_event_parameters("OnServerEvent"), Some([Some("player")].as_slice()));
        assert_eq!(roblox_signal_parameters("GetInstanceAddedSignal"), Some([Some("instance")].as_slice()));
        assert_eq!(roblox_method_arguments("Lerp", 2), ["", "alpha"]);
        // A two-argument `Play` is no documented one: Sound and Tween take none.
        assert!(roblox_method_arguments("Play", 2).is_empty());
        assert_eq!(library_arguments("Color3", "fromRGB", 3), ["red", "green", "blue"]);
        assert!(library_arguments("math", "random", 1).is_empty());
    }

    #[test]
    fn several_results_take_the_names_the_api_gives_them() {
        assert_eq!(roblox_method_results("ToHSV"), ["hue", "saturation", "value"]);
        assert_eq!(roblox_method_results("GetBoundingBox"), ["cframe", "size"]);
        assert_eq!(roblox_method_results("GetChildren"), [] as [&str; 0]);
        assert_eq!(library_results(Some("string"), "find"), ["start", "finish"]);
        assert_eq!(library_results(None, "find"), [] as [&str; 0]);
    }
}
