//! What Luau and Roblox document of their functions: of which types the results
//! and the arguments are, and which types have a method. What stands here is
//! written into the output as a type, so a row is here only if it holds in
//! every case; [`super::api`] has more, because its words only name.

use crate::engine::tree::Binary;

/// Some types as bits: of a value that is one of them.
pub(super) type Types = u64;

/// By bit, in the order they are written.
pub(super) const TYPES: [&str; 35] = [
    "nil",
    "boolean",
    "number",
    "string",
    "vector",
    "Vector3",
    "Vector2",
    "Color3",
    "UDim2",
    "UDim",
    "CFrame",
    "ColorSequence",
    "ColorSequenceKeypoint",
    "NumberSequence",
    "NumberSequenceKeypoint",
    "NumberRange",
    "TweenInfo",
    "BrickColor",
    "Rect",
    "Ray",
    "buffer",
    "thread",
    "Random",
    "RaycastParams",
    "OverlapParams",
    "RaycastResult",
    "RBXScriptSignal",
    "DateTime",
    "Instance",
    "Player",
    "Model",
    "BasePart",
    "Humanoid",
    "Camera",
    "AnimationTrack",
];

/// The bit of a type; one that is not there does not compile where this is asked for a constant.
const fn of(name: &str) -> Types {
    let mut bit = 0;
    while !same(TYPES[bit].as_bytes(), name.as_bytes()) {
        bit += 1;
    }
    1 << bit
}

const fn same(one: &[u8], other: &[u8]) -> bool {
    let mut at = 0;
    while at < one.len() && at < other.len() && one[at] == other[at] {
        at += 1;
    }
    at == one.len() && at == other.len()
}

/// The bit of a type somebody names.
pub(super) fn named(name: &str) -> Option<Types> {
    TYPES.iter().position(|known| *known == name).map(|bit| 1 << bit)
}

pub(super) const NIL: Types = of("nil");
pub(super) const BOOLEAN: Types = of("boolean");
pub(super) const NUMBER: Types = of("number");
pub(super) const STRING: Types = of("string");
pub(super) const VECTOR: Types = of("vector");
pub(super) const VECTOR3: Types = of("Vector3");
const VECTOR2: Types = of("Vector2");
const CFRAME: Types = of("CFrame");
const COLOR3: Types = of("Color3");
const UDIM2: Types = of("UDim2");
const BUFFER: Types = of("buffer");
const THREAD: Types = of("thread");
const RANDOM: Types = of("Random");
const PARAMS: Types = of("RaycastParams");
const OVERLAP: Types = of("OverlapParams");
const RESULT: Types = of("RaycastResult");
const SIGNAL: Types = of("RBXScriptSignal");
/// Written only where it may be `nil`: that something is an instance everybody sees.
pub(super) const INSTANCE: Types = of("Instance");
const PLAYER: Types = of("Player");
const MODEL: Types = of("Model");
const PART: Types = of("BasePart");
const HUMANOID: Types = of("Humanoid");
const CAMERA: Types = of("Camera");
const TRACK: Types = of("AnimationTrack");

/// A boolean that can only be `false`: `x and 1 or 2` never gives it.
pub(super) const FALSE: Types = 1 << 62;
/// What is not written: a table, or any object the names above leave out.
pub(super) const TABLE: Types = 1 << 63;
const INSTANCES: Types = INSTANCE | PLAYER | MODEL | PART | HUMANOID | CAMERA | TRACK;
/// What the bytecode records as `userdata`, because it knows no more.
pub(super) const CLASSES: Types = INSTANCES | RANDOM | PARAMS | OVERLAP | RESULT | SIGNAL | of("DateTime");
/// What has no fields.
pub(super) const PLAIN: Types = NIL | BOOLEAN | NUMBER | STRING | BUFFER | THREAD;
const VECTORS: Types = VECTOR | VECTOR3 | VECTOR2;
/// What `*`, `/` and `-x` take, but for what a script makes itself.
pub(super) const SCALED: Types = NUMBER | VECTORS | CFRAME;

/// What a function of a library gives: one value, or it raises. The first
/// argument is `"#"`: `counts`.
pub(super) fn library(table: &[u8], name: &[u8], count: u16, counts: bool) -> Option<Types> {
    Some(match (table, name) {
        (
            b"math",
            b"abs" | b"acos" | b"asin" | b"atan" | b"atan2" | b"ceil" | b"cos" | b"cosh" | b"deg" | b"exp" | b"floor"
            | b"fmod" | b"log" | b"log10" | b"max" | b"min" | b"pow" | b"rad" | b"random" | b"sin" | b"sinh" | b"sqrt"
            | b"tan" | b"tanh" | b"clamp" | b"sign" | b"round" | b"noise" | b"lerp" | b"map",
        )
        | (
            b"bit32",
            b"arshift" | b"band" | b"bnot" | b"bor" | b"bxor" | b"countlz" | b"countrz" | b"extract" | b"lrotate"
            | b"lshift" | b"replace" | b"rrotate" | b"rshift" | b"byteswap",
        )
        | (
            b"buffer",
            b"len" | b"readi8" | b"readu8" | b"readi16" | b"readu16" | b"readi32" | b"readu32" | b"readf32" | b"readf64",
        )
        | (b"string", b"len")
        | (b"os", b"clock")
        | (b"task", b"wait")
        | (b"", b"tick") => NUMBER,
        (b"", b"select") if counts => NUMBER,
        // Of a date it is `nil` where there is no such time.
        (b"os", b"time") if count == 0 => NUMBER,
        (b"", b"tonumber") | (b"table", b"find") => NUMBER | NIL,
        (b"string", b"format" | b"sub" | b"rep" | b"lower" | b"upper" | b"reverse" | b"char")
        | (b"table", b"concat")
        | (b"buffer", b"tostring" | b"readstring")
        | (b"utf8", b"char")
        | (b"", b"tostring" | b"type" | b"typeof") => STRING,
        (b"", b"rawequal") | (b"bit32", b"btest") | (b"table", b"isfrozen") => BOOLEAN,
        (b"buffer", b"create" | b"fromstring") => BUFFER,
        (b"coroutine", b"create") | (b"task", b"spawn" | b"defer" | b"delay") => THREAD,
        (b"vector", b"create") => of("vector"),
        (b"Instance", b"new") => INSTANCE,
        (b"DateTime", b"now" | b"fromUnixTimestamp" | b"fromUnixTimestampMillis") => of("DateTime"),
        (
            b"Vector3"
            | b"Vector2"
            | b"UDim"
            | b"ColorSequence"
            | b"ColorSequenceKeypoint"
            | b"NumberSequence"
            | b"NumberSequenceKeypoint"
            | b"NumberRange"
            | b"TweenInfo"
            | b"Rect"
            | b"Ray"
            | b"Random"
            | b"RaycastParams"
            | b"OverlapParams",
            b"new",
        )
        | (b"Color3", b"new" | b"fromRGB" | b"fromHSV" | b"fromHex")
        | (b"UDim2", b"new" | b"fromScale" | b"fromOffset")
        | (
            b"CFrame",
            b"new"
            | b"lookAt"
            | b"lookAlong"
            | b"Angles"
            | b"fromEulerAnglesXYZ"
            | b"fromEulerAnglesYXZ"
            | b"fromOrientation"
            | b"fromAxisAngle"
            | b"fromMatrix",
        )
        | (
            b"BrickColor",
            b"new" | b"random" | b"White" | b"Black" | b"Red" | b"Green" | b"Blue" | b"Gray" | b"DarkGray" | b"Yellow",
        ) => named(std::str::from_utf8(table).ok()?)?,
        _ => return None,
    })
}

/// What a method gives, the first of its results; `on` says what is known of
/// its object, which few of them need.
pub(super) fn method(name: &[u8], count: u16, on: impl Fn() -> Types) -> Option<Types> {
    Some(match name {
        b"FindFirstChild" | b"FindFirstChildOfClass" | b"FindFirstChildWhichIsA" | b"FindFirstAncestor"
        | b"FindFirstAncestorOfClass" | b"FindFirstAncestorWhichIsA" => INSTANCE | NIL,
        b"WaitForChild" if count == 1 => INSTANCE,
        // It gives up after a time.
        b"WaitForChild" => INSTANCE | NIL,
        b"GetPlayerFromCharacter" | b"GetPlayerByUserId" => PLAYER | NIL,
        b"Raycast" | b"Blockcast" | b"Spherecast" | b"Shapecast" => RESULT | NIL,
        b"LoadAnimation" => TRACK,
        b"GetPropertyChangedSignal" | b"GetAttributeChangedSignal" | b"GetInstanceAddedSignal"
        | b"GetInstanceRemovedSignal" | b"GetMarkerReachedSignal" => SIGNAL,
        b"IsA" | b"IsDescendantOf" | b"IsAncestorOf" | b"HasTag" | b"IsKeyDown" | b"IsMouseButtonPressed"
        | b"IsGamepadButtonDown" | b"IsStudio" | b"IsClient" | b"IsServer" | b"IsTenFootInterface" | b"GetStateEnabled"
        | b"UserOwnsGamePassAsync" | b"IsFriendsWith" | b"IsFriendsWithAsync" | b"IsInGroup" | b"IsInGroupAsync" => BOOLEAN,
        b"GetServerTimeNow" | b"NextNumber" | b"NextInteger" | b"GetMass" | b"GetNetworkPing" | b"GetRankInGroup"
        | b"GetRankInGroupAsync" | b"DistanceFromCharacter" | b"Dot" => NUMBER,
        b"GetFullName" | b"JSONEncode" | b"GenerateGUID" | b"GetNameFromUserIdAsync" | b"GetRoleInGroup" | b"ToHex"
        | b"lower" | b"upper" | b"gsub" => STRING,
        b"GetPivot" | b"GetPrimaryPartCFrame" | b"GetBoundingBox" | b"Orthonormalize" => CFRAME,
        // Of several arguments they give several.
        b"ToObjectSpace" | b"ToWorldSpace" if count == 1 => CFRAME,
        b"PointToObjectSpace" | b"PointToWorldSpace" | b"VectorToObjectSpace" | b"VectorToWorldSpace" if count == 1 => VECTOR3,
        b"GetExtentsSize" | b"GetVelocityAtPosition" | b"NextUnitVector" | b"WorldToViewportPoint"
        | b"WorldToScreenPoint" => VECTOR3,
        b"GetMouseLocation" | b"GetMouseDelta" => VECTOR2,
        b"ScreenPointToRay" | b"ViewportPointToRay" => of("Ray"),
        b"ToOrientation" | b"ToEulerAnglesXYZ" | b"ToEulerAnglesYXZ" | b"ToHSV" => NUMBER,
        b"Lerp" => Some(on()).filter(|&on| on != 0 && on & !(VECTOR3 | VECTOR2 | CFRAME | COLOR3 | UDIM2) == 0)?,
        b"Cross" if on() == VECTOR3 => VECTOR3,
        b"Inverse" if on() == CFRAME => CFRAME,
        b"sub" | b"rep" | b"format" | b"reverse" | b"len" if on() == STRING => return library(b"string", name, count, false),
        _ => return None,
    })
}

/// The results of a method behind the first.
pub(super) fn further(method: &[u8]) -> &'static [Types] {
    match method {
        b"WorldToViewportPoint" | b"WorldToScreenPoint" => &[BOOLEAN],
        b"GetBoundingBox" => &[VECTOR3],
        b"ToOrientation" | b"ToEulerAnglesXYZ" | b"ToEulerAnglesYXZ" | b"ToHSV" => &[NUMBER, NUMBER],
        b"gsub" => &[NUMBER],
        _ => &[],
    }
}

/// What a field of a library holds, or of a value `on` knows the type of.
pub(super) fn field(library: &[u8], name: &[u8], on: impl Fn() -> Types) -> Option<Types> {
    let within = |kinds: Types| {
        let on = on();
        on != 0 && on & !kinds == 0
    };
    Some(match (library, name) {
        (b"math", b"pi" | b"huge") => NUMBER,
        (b"Vector3" | b"Vector2", b"zero" | b"one" | b"xAxis" | b"yAxis") | (b"Vector3", b"zAxis") | (b"CFrame", b"identity") => {
            named(std::str::from_utf8(library).ok()?)?
        }
        // Roblox still takes the old spellings.
        (b"", b"Magnitude" | b"magnitude") if within(VECTORS) => NUMBER,
        (b"", b"X" | b"Y" | b"Z" | b"x" | b"y" | b"z") if within(VECTORS | CFRAME) => NUMBER,
        (b"", b"Unit" | b"unit") if within(VECTORS) => on(),
        (b"", b"Position" | b"p" | b"LookVector" | b"lookVector" | b"RightVector" | b"UpVector") if within(CFRAME) => VECTOR3,
        (b"", b"Rotation") if within(CFRAME) => CFRAME,
        _ => return None,
    })
}

/// What an operator makes of numbers and of the values Roblox lets it have.
pub(super) fn arithmetic(op: Binary, left: Types, right: Types) -> Option<Types> {
    let vector = |kinds: Types| kinds.count_ones() == 1 && kinds & VECTORS != 0;
    match (op, left, right) {
        (_, NUMBER, NUMBER) => Some(NUMBER),
        (Binary::Add | Binary::Sub, CFRAME, VECTOR3) => Some(CFRAME),
        (Binary::Mul, CFRAME, CFRAME | VECTOR3) => Some(right),
        (Binary::Add | Binary::Sub | Binary::Mul | Binary::Div, ..) if left == right && vector(left) => Some(left),
        (Binary::Mul | Binary::Div, _, NUMBER) if vector(left) => Some(left),
        (Binary::Mul, NUMBER, _) if vector(right) => Some(right),
        _ => None,
    }
}

/// The type an argument of a library function has to have, if it is one.
pub(super) fn library_argument(table: &[u8], name: &[u8], slot: u8, count: u16) -> Option<Types> {
    Some(match (table, name, slot) {
        (b"math" | b"bit32" | b"NumberSequenceKeypoint" | b"UDim", ..)
        | (b"string", b"char", _)
        | (b"string", b"sub" | b"byte", 1 | 2)
        | (b"string", b"rep", 1)
        | (b"string", b"find", 2)
        | (b"table", b"create", 0)
        | (b"task", b"wait" | b"delay", 0)
        | (b"", b"wait" | b"delay", 0)
        | (b"vector", b"create", _)
        | (b"Vector3" | b"Vector2" | b"Color3" | b"NumberRange", b"new", _)
        | (b"Color3", b"fromRGB" | b"fromHSV", _)
        | (b"UDim2", b"fromScale" | b"fromOffset", _)
        | (b"CFrame", b"Angles" | b"fromEulerAnglesXYZ" | b"fromEulerAnglesYXZ" | b"fromOrientation", _)
        | (b"CFrame", b"fromAxisAngle", 1)
        | (b"ColorSequenceKeypoint", b"new", 0)
        | (b"TweenInfo", b"new", 0 | 3 | 5)
        | (b"buffer", b"create", 0) => NUMBER,
        (b"UDim2", b"new", _) if count == 4 => NUMBER,
        (b"CFrame", b"new", _) => if count < 3 { VECTOR3 } else { NUMBER },
        (
            b"string",
            b"len" | b"lower" | b"upper" | b"reverse" | b"sub" | b"byte" | b"rep" | b"split" | b"find" | b"match"
            | b"gmatch" | b"gsub" | b"format",
            0,
        )
        | (b"string", b"split" | b"find" | b"match" | b"gmatch" | b"gsub", 1)
        | (b"table", b"concat", 1)
        | (b"buffer", b"fromstring", 0)
        | (b"buffer", b"writestring", 2)
        | (b"Color3", b"fromHex", 0)
        | (b"Instance", b"new", 0)
        | (b"utf8", b"len" | b"codepoint" | b"codes", 0) => STRING,
        (b"TweenInfo", b"new", 4) => BOOLEAN,
        (b"buffer", _, 0) | (b"buffer", b"copy", 2) => BUFFER,
        (b"buffer", ..) => NUMBER,
        (b"coroutine", b"resume" | b"close" | b"status", 0) | (b"task", b"cancel", 0) => THREAD,
        (b"CFrame", b"lookAt" | b"lookAlong" | b"fromMatrix", _) | (b"CFrame", b"fromAxisAngle", 0) | (b"Ray", b"new", _) => VECTOR3,
        (b"ColorSequenceKeypoint", b"new", 1) => COLOR3,
        (
            b"table",
            b"insert" | b"remove" | b"sort" | b"concat" | b"unpack" | b"find" | b"clear" | b"clone" | b"freeze"
            | b"isfrozen" | b"maxn" | b"move",
            0,
        )
        | (b"", b"ipairs" | b"unpack" | b"rawget" | b"rawset" | b"setmetatable", 0) => TABLE,
        _ => return None,
    })
}

/// The same of a method, by the number of its arguments.
pub(super) fn method_argument(name: &[u8], slot: u8, count: u16) -> Option<Types> {
    Some(match (name, slot, count) {
        (
            b"FindFirstChild" | b"WaitForChild" | b"FindFirstChildOfClass" | b"FindFirstChildWhichIsA" | b"FindFirstAncestor"
            | b"FindFirstAncestorOfClass" | b"FindFirstAncestorWhichIsA" | b"IsA" | b"GetService" | b"GetAttribute"
            | b"GetAttributeChangedSignal" | b"GetPropertyChangedSignal" | b"GetMarkerReachedSignal" | b"GetTagged"
            | b"GetInstanceAddedSignal" | b"GetInstanceRemovedSignal" | b"JSONDecode" | b"UnbindFromRenderStep"
            | b"UnbindAction",
            0,
            _,
        )
        | (b"SetAttribute" | b"BindToRenderStep" | b"BindAction" | b"BindActionAtPriority" | b"SetCore", 0, 2..)
        | (b"AddTag" | b"RemoveTag" | b"HasTag", 0, 1)
        | (b"AddTag" | b"RemoveTag" | b"HasTag", 1, 2) => STRING,
        (b"WaitForChild" | b"BindToRenderStep", 1, _)
        | (b"NextInteger" | b"UserOwnsGamePassAsync", _, 2)
        | (b"NextNumber" | b"AdjustWeight", ..)
        | (b"GetPlayerByUserId" | b"GetNameFromUserIdAsync" | b"AdjustSpeed", 0, 1)
        | (b"GetPartBoundsInRadius" | b"Spherecast", 1, _) => NUMBER,
        (b"PivotTo" | b"SetPrimaryPartCFrame" | b"ToObjectSpace" | b"ToWorldSpace", ..)
        | (b"Blockcast" | b"GetPartBoundsInBox", 0, _) => CFRAME,
        (b"PointToObjectSpace" | b"PointToWorldSpace" | b"VectorToObjectSpace" | b"VectorToWorldSpace", ..)
        | (b"WorldToViewportPoint" | b"WorldToScreenPoint" | b"ApplyAngularImpulse", 0, 1)
        | (b"Raycast", 0 | 1, 2 | 3)
        | (b"Blockcast", 1 | 2, _)
        | (b"Spherecast", 0 | 2, _)
        | (b"GetPartBoundsInBox", 1, _)
        | (b"GetPartBoundsInRadius", 0, _) => VECTOR3,
        (b"Raycast", 2, 3) | (b"Blockcast" | b"Spherecast", 3, _) => PARAMS,
        (b"GetPartBoundsInBox" | b"GetPartBoundsInRadius", 2, _) => OVERLAP,
        (b"SetStateEnabled" | b"SetCoreGuiEnabled", 1, 2) => BOOLEAN,
        (b"IsDescendantOf" | b"IsAncestorOf", 0, 1) | (b"AddItem" | b"HasTag" | b"AddTag" | b"RemoveTag", 0, 2) => INSTANCES,
        _ => return None,
    })
}

/// What has a method, if that is known.
pub(super) fn receiver(method: &[u8]) -> Option<Types> {
    Some(match method {
        b"sub" | b"gsub" | b"gmatch" | b"lower" | b"upper" | b"byte" | b"split" => STRING,
        b"match" | b"find" | b"format" | b"rep" | b"len" | b"reverse" => STRING | TABLE,
        b"AdjustSpeed" | b"AdjustWeight" | b"GetMarkerReachedSignal" | b"GetTimeOfKeyframe" => TRACK,
        b"Play" | b"Stop" => TRACK | TABLE,
        b"NextNumber" | b"NextInteger" | b"NextUnitVector" => RANDOM,
        b"ToObjectSpace" | b"ToWorldSpace" | b"PointToObjectSpace" | b"PointToWorldSpace" | b"VectorToObjectSpace"
        | b"VectorToWorldSpace" | b"ToEulerAnglesXYZ" | b"ToEulerAnglesYXZ" | b"ToOrientation" | b"ToAxisAngle" => CFRAME,
        b"ToHSV" | b"ToHex" => COLOR3,
        b"SetPrimaryPartCFrame" | b"GetPrimaryPartCFrame" | b"GetExtentsSize" => MODEL,
        b"PivotTo" | b"GetPivot" => MODEL | PART,
        b"SetNetworkOwner" | b"ApplyAngularImpulse" => PART,
        b"SetStateEnabled" | b"GetStateEnabled" | b"UnequipTools" => HUMANOID,
        b"WorldToViewportPoint" | b"WorldToScreenPoint" | b"ViewportPointToRay" | b"ScreenPointToRay" => CAMERA,
        b"IsFriendsWithAsync" | b"GetRankInGroup" | b"GetRoleInGroup" | b"LoadCharacter" | b"GetNetworkPing" => PLAYER,
        b"FindFirstChild" | b"WaitForChild" | b"FindFirstChildOfClass" | b"FindFirstChildWhichIsA" | b"FindFirstAncestor"
        | b"FindFirstAncestorOfClass" | b"FindFirstAncestorWhichIsA" | b"GetChildren" | b"GetDescendants" | b"IsA"
        | b"IsDescendantOf" | b"IsAncestorOf" | b"GetFullName" | b"GetAttribute" | b"SetAttribute" | b"GetAttributes"
        | b"GetAttributeChangedSignal" | b"GetPropertyChangedSignal" | b"HasTag" | b"AddTag" | b"RemoveTag" | b"GetTags"
        | b"ClearAllChildren" | b"Clone" | b"Destroy" => INSTANCES | TABLE,
        _ => return None,
    })
}

/// Whether one type has a field: of a class only what no other has under
/// another meaning.
pub(super) fn has(on: Types, name: &[u8]) -> bool {
    if on & INSTANCES != 0 && matches!(name, b"Name" | b"Parent" | b"ClassName" | b"Destroying" | b"AncestryChanged") {
        return true;
    }
    match on {
        CFRAME => matches!(
            name,
            b"Position" | b"Rotation" | b"X" | b"Y" | b"Z" | b"LookVector" | b"RightVector" | b"UpVector" | b"XVector"
                | b"YVector" | b"ZVector" | b"p" | b"x" | b"y" | b"z" | b"lookVector" | b"rightVector" | b"upVector"
        ),
        VECTOR3 => {
            matches!(name, b"X" | b"Y" | b"Z" | b"Magnitude" | b"Unit" | b"x" | b"y" | b"z" | b"magnitude" | b"unit")
        }
        VECTOR2 => matches!(name, b"X" | b"Y" | b"Magnitude" | b"Unit" | b"x" | b"y" | b"magnitude" | b"unit"),
        COLOR3 => matches!(name, b"R" | b"G" | b"B" | b"r" | b"g" | b"b"),
        PARAMS => matches!(name, b"FilterDescendantsInstances" | b"FilterType" | b"IgnoreWater" | b"CollisionGroup" | b"RespectCanCollide"),
        TRACK => matches!(
            name,
            b"Animation" | b"IsPlaying" | b"Length" | b"Looped" | b"Priority" | b"Speed" | b"TimePosition" | b"Stopped"
                | b"Ended" | b"DidLoop" | b"WeightCurrent" | b"WeightTarget" | b"KeyframeReached"
        ),
        PLAYER => matches!(
            name,
            b"UserId" | b"DisplayName" | b"Character" | b"CharacterAdded" | b"CharacterRemoving" | b"Team" | b"PlayerGui"
                | b"Backpack" | b"AccountAge" | b"MembershipType" | b"Chatted"
        ),
        MODEL => matches!(name, b"PrimaryPart" | b"WorldPivot"),
        PART => matches!(
            name,
            b"CFrame" | b"Position" | b"Orientation" | b"Size" | b"Color" | b"Material" | b"Transparency" | b"Anchored"
                | b"CanCollide" | b"CanTouch" | b"CanQuery" | b"Massless" | b"Touched" | b"TouchEnded"
                | b"AssemblyLinearVelocity" | b"AssemblyAngularVelocity" | b"AssemblyMass" | b"AssemblyRootPart"
                | b"CollisionGroup" | b"CustomPhysicalProperties"
        ),
        HUMANOID => matches!(
            name,
            b"Health" | b"MaxHealth" | b"WalkSpeed" | b"JumpPower" | b"JumpHeight" | b"HipHeight" | b"MoveDirection"
                | b"FloorMaterial" | b"RootPart" | b"SeatPart" | b"Sit" | b"PlatformStand" | b"AutoRotate" | b"Died"
                | b"HealthChanged" | b"StateChanged" | b"RigType" | b"Jump"
        ),
        CAMERA => matches!(name, b"CFrame" | b"Focus" | b"FieldOfView" | b"ViewportSize" | b"CameraType" | b"CameraSubject"),
        _ => false,
    }
}
