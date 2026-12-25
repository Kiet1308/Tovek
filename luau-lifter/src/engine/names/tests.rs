//! Each test is a small program and the names its variables get, in the order
//! they are declared in it.

mod methods;
mod names;
mod parse;
mod times;
mod types;

use std::time::{Duration, Instant};

use self::parse::{Parsed, parse};
use super::{Input, Names, Workspace, assign, misread, vocabulary as w, words};
use crate::{
    deserializer::{chunk::Chunk, function::*},
    engine::tree::{FnId, Text},
};

struct Done {
    program: Parsed,
    names: Names,
    took: Duration,
}

fn run(source: &'static str, script: Option<&str>, unique: bool) -> Done {
    run_typed(source, script, unique, &[])
}

/// With the recorded types of the parameters of the first functions.
fn run_typed(source: &'static str, script: Option<&str>, unique: bool, types: &[&[u8]]) -> Done {
    run_parsed(parse(source), source, script, unique, types)
}

fn run_parsed(mut program: Parsed, source: &str, script: Option<&str>, unique: bool, types: &[&[u8]]) -> Done {
    for (index, function) in program.tree.functions.iter_mut().skip(1).take(types.len()).enumerate() {
        function.proto = index as u32;
    }
    let chunk = Chunk {
        version: 14,
        bytes: &[],
        rest: &[],
        string_table: program.strings.clone(),
        functions: types.iter().map(|types| prototype(types)).collect(),
        main: 0,
        userdata_type_names: Vec::new(),
        classes: Vec::new(),
        first_classes: false,
        settled: false,
    };
    let start = Instant::now();
    let names = assign(&mut program.tree, &Input { chunk: &chunk, script, unique, vector3: false, game: true, others: None, reasons: false }, &mut Workspace::default())
        .expect("names that are right");
    let took = start.elapsed();
    assert_eq!(misread(&program.tree, &names, &program.strings), Vec::<String>::new(), "{source}");
    Done { program, names, took }
}

fn prototype(types: &[u8]) -> Function<'static> {
    let type_info = FunctionTypeInfo { parameter_types: types.to_vec(), ..FunctionTypeInfo::default() };
    Function { num_parameters: types.len() as u8, type_info: Some(type_info), ..Function::default() }
}

impl Done {
    fn text(&self, text: Text) -> &str {
        std::str::from_utf8(self.program.tree.text(&self.program.strings, text)).unwrap()
    }

    fn names(&self) -> String {
        self.names.of.iter().map(|&name| self.text(name)).collect::<Vec<_>>().join(" ")
    }

    /// The names of the functions written with a colon.
    fn methods(&self) -> String {
        let methods = self.program.tree.functions.iter().filter(|function| function.method);
        methods.map(|function| self.text(Text(function.name - 1))).collect::<Vec<_>>().join(" ")
    }

    fn returns(&self, function: u32) -> &str {
        match self.program.tree.functions[FnId(function).index()].returns {
            0 => "",
            text => self.text(Text(text - 1)),
        }
    }
}

#[track_caller]
fn check(source: &'static str, expected: &str) {
    assert_eq!(run(source, None, false).names(), expected, "{source}");
}

/// Of a body that is a function, so that nothing is the head of a script.
#[track_caller]
fn check_all(cases: &[(&'static str, &str)]) {
    for (source, expected) in cases {
        check(source, expected);
    }
}

// ---- what a value calls itself

#[test]
fn a_letter_a_time_and_a_place_say_what_they_are() {
    check_all(&[
        ("local a = 1 local b = string.sub(x, a, a) print(b)", "v char"),
        ("local a = 1 local b = x:sub(a, a + 1) print(b)", "v text"),
        ("local a, b = string.byte(x, 1, 2) print(a, b)", "byte byte2"),
        ("local a = os.clock() + 3 print(a)", "endTime"),
        ("local a = os.clock() local b = (os.clock() - a) / 3 print(b)", "startTime progress"),
        ("local a = x.Position + Vector3.new(0, 1, 0) print(a)", "position"),
        ("local a = x.Position local b = a - y.Position print(b)", "position offset"),
        ("local a = x.Position.X + x.Size.X * 0.5 print(a)", "x"),
        // It may be a vector.
        ("local a = y() + x() * (z.Size.X / 2) print(a)", "sum"),
        ("local a = x.a.X + x.b.Y print(a)", "sum"),
        ("local a = Symbol.named(\"Portal\") print(a)", "Portal"),
        ("local a = Promise.all(x) print(a)", "promise"),
        ("local a = x.Create(\"Part\") local b = x:Create(a, TweenInfo.new(1), {}) print(b)", "instance tween"),
        ("local a, b = x.useBinding(1) print(a, b)", "state setState"),
        ("local a = React.useMemo(function() return x:GetGuiInset() end, {}) print(a)", "guiInset"),
        ("local a = CollectionService:GetTagged(\"Door\") print(a)", "doors"),
        ("local a = CollectionService:GetTagged(\"Door\")[1] print(a)", "door"),
        ("local a = settings.get(\"BOTTLE_SPEED\") print(a)", "bottleSpeed"),
        ("local a = x.Speed local b = a * 1.5 print(a, b)", "speed scaledSpeed"),
        ("local a = x.Goal local b = a:Lerp(y, 0.5) print(a, b)", "goal lerpedGoal"),
        ("local a = x.Speed local b = math.max(1, a) print(a, b)", "speed clampedSpeed"),
        ("local a = x.Speed local b = if y then a else 5 print(a, b)", "speed speed2"),
        ("local a = if x then y.PULL_SPEED else y.PUSH_SPEED print(a)", "speed"),
        ("local a = y.p.Position - z() * (x.Size.Y / 2) print(a)", "difference"),
        ("local a = { \"rbxassetid://1\", \"rbxassetid://2\" } print(a[x])", "assetIds"),
        // `vector2` is a type.
        ("local a = x() local b = y() print(a + Vector3.new(1, 2, 3), b + Vector3.new(1, 2, 3))", "vector vector_2"),
        ("local a = Util.Sound:Play(\"Slash\") print(a)", "sound"),
        ("local a = Audio.PlaySound(1) print(a)", "sound"),
        ("local a, b = x.go() if a then print(b) end", "success result"),
        ("local a = { Value = 0, Active = false } a.Value = 1 print(a.Value)", "state"),
        // What stands in for a track that is not there.
        ("local a if x then a = y:LoadAnimation(z) else a = { Play = 1 } end print(a)", "track"),
        ("local a = select(\"#\", ...) print(a)", "count"),
        ("local a = x.Amount if type(a) == \"function\" then a = a(y) end print(a)", "amount"),
        ("local a = {} for b, c in x() do a[y:gsub(\"a\", \"b\")] = c.Part end return a", "parts _ v"),
    ]);
}

#[test]
fn uses_of_a_parameter_say_which_one_it_is() {
    check_all(&[
        // One of the things it is put among, or passed for each of.
        ("x.f = function(a) table.insert(y.messages, 1, a) end", "message"),
        ("x.f = function(a, b) y.players[a] = b end", "key player"),
        ("x.f = function(a) table.insert(y.cleanupTable, a) end", "p"),
        ("List.filter(x.groups, function(a) return a == 1 end)", "group"),
        // What it is compared with.
        ("x.f = function(a) return a == y.UserId end", "userId"),
        ("x.f = function(a) return a == Enum.KeyCode.E end", "keyCode"),
        ("x.f = function(a) return a == Config.Mode end", "p"),
        ("x.f = function(a) return a == LocalPlayer end", "player"),
        // Every loop over the tools has tools, also the one before that says so.
        (
            "x.f = function(a) for _, b in a do y(b.price) end for _, c in a do if c:IsA(\"Tool\") then y(c) end end end",
            "tools _ tool _ tool",
        ),
        ("Promise.new(function(a, b, c) if x then a() else b() end end)", "resolve reject _"),
        // Two ends of one thing, and a parent.
        ("x.f = function(a, b) y.Part0 = a y.Part1 = b y.Parent = b end", "part0 part1"),
        ("x.f = function(a) y.Parent = a end", "parent"),
    ]);
}

/// Set for a touch as well, it is no `isMouseButton1`.
#[test]
fn one_test_of_several_names_nothing() {
    check(
        "x.f = function(a) local b = false if a.kind == 1 then b = true else b = a.key == \"ButtonR2\" end if b then y() end end",
        "p flag",
    );
}

#[test]
fn a_value_is_called_what_it_is_read_from() {
    check_all(&[
        ("local a = x.Humanoid print(a)", "humanoid"),
        ("local a = x._light print(a)", "light"),
        ("local a = x.SpinTrail:Clone() print(a) local b = x.Part:Clone() print(b)", "spinTrailClone clone"),
        ("local a = trove:Clone(x.SpinTrail) print(a) local function f(b) print(b) end f(a)", "spinTrailClone f spinTrail"),
        ("local a = x:FindFirstChild(\"UIListLayout\") print(a)", "uiListLayout"),
        ("local a = x:GetAttribute(\"OwnerId\") print(a)", "ownerId"),
        ("local a = x:GetChildren() print(a)", "children"),
        ("local a = x:GetPlayerFromCharacter(y) print(a)", "player"),
        ("local a = x:Clone() print(a)", "clone"),
        ("local a = x.Touched:Connect(print) print(a)", "touchedConnection"),
        ("local a = x:GetPropertyChangedSignal(\"Health\"):Connect(print) print(a)", "healthChangedConnection"),
        ("local a = x.CharacterAdded:Wait() print(a)", "character"),
        ("local a = x.Heartbeat:Wait() print(a)", "dt"),
        ("local a = 0.5 while y do z(a) a = x.RenderStepped:Wait() end", "dt"),
        ("local a = x.AncestryChanged:Wait() print(a)", "result"),
        ("local a = UserSettings() print(a.X)", "userSettings"),
        ("local a = Instance.new(\"Part\") print(a)", "part"),
        ("local a = Color3.fromRGB(1, 2, 3) print(a)", "color"),
        ("local a, b = Color3.fromRGB(255, 255, 255), Color3.new() local c = f() and a or b print(a, b, c)", "white black color"),
        ("local a, b = Color3.new(1, 0.5, 0), Color3.fromRGB(255, 255, 0) print(a, b)", "color yellow"),
        ("local a = Vector2.new(1, 2) local b = Vector2.new(3, 4) print(a, b)", "vector2 vector2_2"),
        ("local a = tonumber(x.PlaceId) print(a)", "placeId"),
        ("local a = tonumber(\"5\", 16) print(a)", "number"),
        ("local a = math.clamp(x.Scale or 0, 0, 1) print(a)", "scale"),
        ("local a = math.clamp(f(), 0, 1) print(a)", "clamped"),
        ("local a = math.max(x.Count, 1) print(a)", "count"),
        ("local a = math.max(x.LeftWidth, y.Width) print(a)", "maxWidth"),
        ("local a = math.max(x.Left, y.Right) print(a)", "max"),
        ("local a = x.Character or x.CharacterAdded:Wait() print(a)", "character"),
        ("local a = t[k] or t.Icon print(a)", "icon"),
        ("local a = os.clock() print(a)", "now"),
        ("local a = x.Open == true print(a)", "open"),
        ("local a = x.Open == false print(a)", "flag"),
        ("local a = f() > 0 print(a)", "flag"),
        ("local a = script.Parent print(a)", "parent"),
        ("local a = script.Parent a.Equipped:Connect(f)", "tool"),
        ("local a = script.Parent print(a.Equipped, a.WalkSpeed)", "parent"),
        ("local a = x.Players:FindFirstChild(name) print(a)", "player"),
        ("local a = x.Frame:FindFirstChild(name) print(a)", "child"),
        ("local a = x:Clone():SetName(y) print(a)", "clone"),
        ("local a = Popup.New(\"Open the door\") print(a)", "popup"),
        ("local a = sortItems(x) print(a)", "sortedItems"),
        ("local a = snapPointToPlane(x) print(a)", "snappedPoint"),
        ("local a = lib.mergeDeep(x) print(a)", "merged"),
        ("local a = lib.serialize_for_save(x) print(a)", "serialized"),
        ("local a = x.Owner ~= nil print(a)", "hasOwner"),
        ("local a = #x.Parts > 0 print(a)", "hasParts"),
        ("local a = f() ~= nil print(a)", "flag"),
        ("local a = if x then y.Speed else 5 print(a)", "speed"),
        ("local a = if x then y.WalkSpeed else z.RunSpeed print(a)", "speed"),
        ("local a = if x then y.Speed else f() print(a)", "v"),
        ("local a = x and script or y.Part print(a)", "v"),
        ("local a = x and y.Left or z.Left print(a)", "left"),
        ("local a = page:add_section() print(a)", "section"),
        ("local a = lib.on_surface(x) print(a)", "result"),
        ("local a = x[1] if a == \"Sword\" then g() elseif a == \"Gun\" then h() end", "kind"),
        ("local a = f() if a == \"ok\" then g() elseif a == \"late\" then h() end", "result"),
        ("local a = config:Get({ \"Settings\", \"Volume\" }) print(a)", "volume"),
        ("local a = config:GetExpect(\"Settings.Volume\") print(a)", "volume"),
        ("local a = x:JSONDecode(y) print(a)", "decoded"),
        ("local a = x:Get(\"rbxassetid://1\") print(a)", "result"),
        ("local a = React.useContext(ThemeContext) print(a)", "theme"),
        ("local a = React.useContext(x.y) print(a)", "context"),
        ("local a = require(x.Tags) local b = React.useContext(a) print(b)", "Tags tags"),
        ("local a = require(x.Types.Eggs) local b = require(x.Directory.Eggs) print(a, b)", "Eggs DirectoryEggs"),
        ("local a = kind == States.Round.Over print(a)", "isOver"),
        ("local a = kind == x.Count print(a)", "flag"),
        ("local a = useFavorites() print(a)", "favorites"),
        ("local a = ButtonFactory.Create(x) print(a)", "button"),
        ("local a = create(\"TextBox\") local b = a({}) print(b)", "textBox result"),
        ("local a = create(\"TextBox\")({}) print(a)", "textBox"),
        ("local a = x.Ends - DateTime.now().UnixTimestamp print(a)", "timeLeft"),
        ("local a = PartUtil.Create(x) print(a)", "result"),
        ("local a = buffer.readu32(b, 0) print(a)", "v"),
        ("local a = x % 60 print(a)", "remainder"),
        ("local a = x.Coins.Value print(a)", "coins"),
        ("local a = x:FindFirstChild(\"Coins\").Value print(a)", "coins"),
        ("local a = f().Value print(a)", "value"),
        ("local a = f().Value x.Closed = a print(a)", "closed"),
        ("local a = f() local b = math.floor(a / 60) local c = a % 60 print(b, c)", "result minutes seconds"),
        ("local a = f() local b = a // 3600 local c = a // 60 % 60 print(b, c)", "seconds hours minutes"),
        ("local a = f() local b = math.floor(a / 60) print(b)", "result rounded"),
        ("local a = x.Speed local b = math.round(a) print(b)", "speed roundedSpeed"),
        ("local a = Config.get() print(a)", "config"),
        ("local a = x.Level local b = a:get() print(b)", "level levelValue"),
        ("local a = x.Items.Get(y) print(a)", "item"),
        ("local a = x.EffectCmds.Get(y) print(a)", "result"),
        ("local a = require(x.GetSounds)() print(a)", "sounds"),
        ("local a = x:TryGetPlayer() print(a)", "player"),
        ("local a = next(x) print(a)", "key"),
        ("local a = os.clock() - x.Begun print(a)", "elapsed"),
        ("local a = x.Ends - workspace:GetServerTimeNow() print(a)", "timeLeft"),
        ("local a = f() for b = 1, a do local c = b / a print(c) end", "count i fraction"),
        ("local a = f() for b in x do local c = b.Point print((c - a).Magnitude) a = c end", "lastPoint k point"),
        ("local a = kind == Enum.FillDirection.Horizontal print(a)", "isHorizontal"),
        ("local a = kind == Enum.KeyCode.A print(a)", "isKeyCodeA"),
        ("local a = config:Get(\"EmitDelay\") print(a)", "emitDelay"),
        ("local a = utils.merge(x, y) print(a)", "merged"),
        ("local a = x:Fire() print(a)", "result"),
        ("local a = rng:NextNumber() print(a)", "number"),
        ("local a = integer.band(x, y) print(a)", "result"),
        ("local a = x[1] print(a)", "entry"),
        ("local a = x.Parts[1] print(a)", "part"),
        ("local a = x.End1 print(a)", "end1"),
        ("local a = x[\"end\"] print(a)", "v"),
        ("local a = x.self print(a)", "v"),
    ]);
}

#[test]
fn distances_and_differences() {
    check_all(&[
        ("local a = (x.Position - y.Position).Magnitude print(a)", "distance"),
        ("local a = (x.Position - y.Position).Unit print(a)", "direction"),
        ("local a = x.Position - y.Position print(a)", "offset"),
        ("local a, b = x.x - y.x, x.y - y.y print(a, b)", "dx dy"),
        ("local a = x.x - y.y print(a)", "difference"),
        ("local a = x.LeftHeight - y.RightHeight print(a)", "heightDifference"),
        ("local a = x.Health / x.MaxHealth print(a)", "healthRatio"),
        ("local a = x.Health / x.MaxMana print(a)", "ratio"),
        ("local a = x.Width * 0.5 print(a)", "halfWidth"),
        ("local a = { ... } print(a)", "args"),
    ]);
}

#[test]
fn modules_keep_their_spelling() {
    check_all(&[
        ("local a = require(script.Signal) print(a)", "Signal"),
        ("local a = require(script.nameOf) print(a)", "nameOf"),
        ("local a = require(script.Parent) print(a)", "parentModule"),
        ("local a = require(\"@pkg/React\") print(a)", "React"),
        ("local a = require(\"./Util/init.luau\") print(a)", "Util"),
        ("local a = require(x:FindFirstChild(name)) print(a)", "module"),
        ("local a = game:GetService(\"Players\") print(a)", "Players"),
        (
            "local a = require(script.loader).load(script) local b = a(\"Maid\") local c = b.new() print(c)",
            "loaded Maid maid",
        ),
        ("local a = game:GetService(\"Storage\"):WaitForChild(\"Remotes\") print(a)", "Remotes"),
        ("local a = loader.createRequire(script) local b = a(x.Packages.Net) print(b)", "Require Net"),
        (
            "local a = _G[script] print(a) local b = a.import(script, script.Parent, \"rx\", \"rx-binder\") print(b)",
            "TS RxBinder",
        ),
    ]);
}

#[test]
fn functions_named_for_what_they_make() {
    check_all(&[
        ("local function getOwnPlot() end local a = getOwnPlot() print(a)", "getOwnPlot ownPlot"),
        ("local function getOrCreateFXPart() end local a = getOrCreateFXPart() print(a)", "getOrCreateFXPart fxPart"),
        ("local function summarizeStatus() end local a = summarizeStatus() print(a)", "summarizeStatus result"),
        ("local function cloneFromNode() end local a = cloneFromNode() print(a)", "cloneFromNode result"),
        ("local function isReady() end local a = isReady() print(a)", "isReady ready"),
        ("local function island() end local a = island() print(a)", "island result"),
        ("local function get_weight_table() end local a = get_weight_table() print(a)", "get_weight_table weightTable"),
        ("local a = x:GetTrackForAnimator(y) print(a)", "track"),
        ("local a = x:GetWaitForChild(y) print(a)", "waitForChild"),
        ("local a = x:evalExpr(y) print(a)", "result"),
        ("local function FrameClock() end local a = FrameClock() print(a)", "FrameClock frameClock"),
        ("local function getRoots() local t = {} return t end print(getRoots())", "getRoots roots"),
    ]);
}

#[test]
fn a_tween_needs_its_service() {
    check("local a = game:GetService(\"TweenService\") local b = a:Create(x, y, z) print(b)", "TweenService tween");
    check("local a = Effects:Create(x, y, z) print(a)", "result");
}

/// What a function calls itself with: a part of what it has, or a step further.
#[test]
fn a_parameter_a_function_passes_on_to_itself() {
    check_all(&[
        ("local function f(a, b) if a.left and b ~= 0 then f(a.left, b - 1) end end f()", "f node depth"),
        ("local function f(a) for _, b in a.children do f(b) end end f()", "f node _ child"),
        ("local function f(a) return a == 0 and 1 or f(a - 1) * 2 end f()", "f n"),
        ("local function f(a, b) print(a[b]) f(a, b + 1) end f()", "f list index"),
        // The way up, and what a caller knows better.
        ("local function f(a) return a:IsA(\"Tool\") or f(a.Parent) end f()", "f tool"),
        ("local function f(a) f(a.next) end f(x.Entry)", "f entry"),
    ]);
}

#[test]
fn several_results() {
    check_all(&[
        ("local a, b = pcall(f) print(a, b)", "success result"),
        ("local a, b = pcall(store.GetAsync, store, key) print(a, b)", "success async"),
        ("local a, b = pcall(require, script.Maid) print(a, b)", "success Maid"),
        ("local a, b, c = color:ToHSV() print(a, b, c)", "hue saturation value"),
        ("local a, b = f() print(a, b)", "v v2"),
        ("local a, b = x:match(\"(%d+)-(%d+)\") print(a, b)", "match match2"),
        ("local a, b = x:match(\"(%d+)-(%d+)\") y.Id = b print(a)", "match id"),
        ("local a, b = React.useState(0) print(a, b)", "state setState"),
        ("local a, b = React.useState(0) print(a) return { setCount = b }", "count setCount"),
    ]);
}

// ---- several stores

#[test]
fn all_stores_have_to_agree() {
    check_all(&[
        ("local a if x then a = p.Left else a = q.Left end print(a)", "left"),
        ("local a if x then a = p.Left else a = p.Right end print(a)", "v"),
        ("local a if x then a = p.RedGradient else a = p.BlueGradient end print(a)", "gradient"),
        ("local a if x then a = p.Left else a = f() end print(a)", "v"),
        ("local a = false a = p.Visible print(a)", "visible"),
        ("local a = p.Size a = a * 2 print(a)", "size"),
        ("local a = p.Node while a do a = a.next end", "node"),
        ("local a = Instance.new(\"Part\") if x then a = Instance.new(\"Model\") end print(a)", "v"),
        ("local a = class.zero a = f(x) print(a)", "v"),
        ("local a = CFrame.identity a = f(x) print(a)", "cframe"),
        ("local a = CFrame.identity a = a * f(x) print(a)", "cframe"),
        ("local a = f() local b = a.Left if x then b = a.Left local c = a.Left b = c end print(b)", "result left left2"),
        ("local a = p.Left a, b = f() print(a)", "left"),
        ("local a = p.Left if x then a = p.Right end print(a)", "v"),
    ]);
}

#[test]
fn a_parameter_that_is_stored_into_keeps_its_name() {
    check("local function f(a) a = x.Humanoid print(a) end f()", "f p");
}

#[test]
fn variables_that_change_have_a_role() {
    check_all(&[
        ("local a = 0 for _, b in x do a = a + b end print(a)", "sum _ v"),
        ("local a = 0 for _, b in x do a += 1 end print(a)", "count _ _"),
        ("local a = 1 for _, b in x do a = a + b * 2 + 1 end print(a)", "sum _ v"),
        ("local a = x.CFrame if y then a = z * CFrame.new(0, 1, 0) end print(a)", "cframe"),
        // What another one held at one time, and what goes on from there.
        ("local a = 0 function f() a += 1 local b = a task.wait(1) if b ~= a then return end g() end", "count thisCount"),
        ("local a = x.Part local b = a while b do b = b.Parent end print(a, b)", "part currentPart"),
        ("local a = math.huge local b = a while b do b = f(b) end print(a, b)", "huge v"),
        ("local a = x.Color if y then a = z end print(a)", "color"),
        ("local a = Vector3.zero if y then a = z() end print(a)", "vector3"),
        ("local a = Vector3.new(0, 0, 0) if y then a = z.Position end print(a)", "position"),
        ("local a = Enum.NormalId.Front if y then a = z() end print(a)", "normalId"),
        ("local a = Lanes.NoLanes if y then a = z() end print(a)", "v"),
        ("local a = 1 while t[a] do a += 1 end", "i"),
        ("local a = 0 while f() do a += task.wait() end print(a)", "elapsed"),
        ("local a = #x while f() do a -= 1 end print(a)", "count"),
        ("local a = 0 function f(b) print(b.Time - a) a = b.Time end", "time value"),
        ("local a = x.Mode function f() local b = x.Mode if b ~= a then a = b end end", "lastMode mode"),
        ("local a for b, c in x do if c > 5 then a = b end end print(a)", "foundKey k v"),
        ("local a = 0 function f(b) x.Now = b print(b - a) a = b end", "lastTime now"),
        ("local a function f(b) x.Target = b a = b end print(a)", "currentTarget target"),
        ("local a = 0 for b in x do a = (a * 31 + b) % 7 end print(a)", "v i"),
        ("local a = 0 while x do print(buffer.readu8(b, a)) a += 4 end", "offset"),
        ("local a = 0 for _, b in x do a = math.max(a, b.Size) end print(a)", "maxSize _ v"),
        ("local a = 0 a = math.max(a, 1) print(a)", "v"),
        ("for _, b in x do local a if b then a = (f()) end print(a) end", "_ v result"),
        ("local a = \"\" for _, b in x do a = a .. b end print(a)", "text _ v"),
        ("local a = os.clock() f() print(os.clock() - a)", "startTime"),
        ("local a = 0 local function f() if os.clock() - a > 1 then a = os.clock() end end f()", "lastTime f"),
        ("local a = tick() f() print(os.clock() - a)", "now"),
        ("local a = os.clock() f() local b = os.clock() - a print(b, b)", "startTime elapsed"),
        ("local a = false for _, b in x do if b then a = true break end end print(a)", "found _ v"),
        ("local a for _, b in crops do if b.Ripe then a = b break end end print(a)", "foundCrop _ crop"),
        (
            "local a, b = math.huge for _, c in crops do local d = c.Size if d < a then a = d b = c end end print(a, b)",
            "minSize foundCrop _ crop size",
        ),
        ("local a local function f(b) if b.Speed ~= a then a = b.Speed end end f()", "speed f p"),
        ("local a sig.Stopped:Once(function() a = true end) print(a)", "stopped"),
        ("local a = false local function f() if a then return end a = true wait(1) a = false end f()", "debounce f"),
        ("local a = false local function f() if a then return end a = true end f()", "done f"),
        ("local a = false task.spawn(function() x() a = true end) while not a do wait() end", "done"),
        ("local a = true task.spawn(function() while a do wait() end end) wait(5) a = false", "running"),
        ("local a = true while a do a = false for i = 1, 3 do if x(i) then a = true end end end", "changed i"),
        ("local a = true for i = 1, 3 do if not a then x(\",\") end x(i) a = false end", "first i"),
        // All of them passed: it is not tested before it is stored.
        ("local a = true for i = 1, 3 do if not x(i) then a = false end end if a then x() end", "flag i"),
        ("local a = true local function f() if a then print(1) end end function g() a = false end f()", "flag f"),
    ]);
}

#[test]
fn text_made_for_an_error_is_a_message() {
    check("local a = string.format(\"%d\", x) error(a) print(1)", "message");
    check("local a = string.format(\"%d\", x) f(a) g(a)", "text");
}

// ---- tables

#[test]
fn tables_are_named_by_what_is_in_them() {
    check_all(&[
        ("local a = {} for _, b in x do local c = b.Model table.insert(a, c) end print(a)", "models _ v model"),
        (
            "local a = {} for b in x do local c = b.Model local d = b.Owner a[d] = c end print(a)",
            "modelsByOwner k model owner",
        ),
        ("local a = {} for b in x do a[b.Id] = true end print(a)", "idSet k"),
        ("local a = {} a[1] = x.Touched:Connect(f) a[2] = y.Ended:Connect(f) print(a)", "connections"),
        ("local a = {} a[1] = x.Touched:Connect(f) a[2] = 5 print(a)", "list"),
        ("local a = { Name = \"Sword\" } print(a)", "sword"),
        ("local a = { Red = x.RedGradient, Blue = x.BlueGradient } print(a)", "gradients"),
        ("local a = { Red = x.RedGradient, Blue = x.Blue } print(a)", "v"),
        ("local a = {} for b in x do a[1] = b.Enabled a[2] = b.Enabled end print(a)", "list k"),
        // Only read, or only passed on: what is written there is all of it.
        ("local a = { Speed = 5, Color = Color3.new(1, 0, 0) } print(a.Speed)", "config"),
        ("local a = { Speed = 5, Kind = Enum.Font.Arial } x.play(y, a)", "options"),
        ("local a = { Speed = 5, Kind = Enum.Font.Arial } x.merge(a, y)", "v"),
        ("local a = { Speed = 5, Kind = y.Kind } x.play(y, a)", "v"),
        ("local function f(a) self._loadedSignal:Connect(a) end f()", "f onLoaded"),
        ("local a = { x = 1, y = f() } React.createElement(\"Frame\", a)", "props"),
        ("local a = React.useCallback(function() end, {}) print(a)", "callback"),
        // Where it goes in is no thing, and what is looked for in it is one.
        ("local function f(a, b) table.insert(x.Parts, a, b) return table.find(x.Parts, b) end f()", "f index part"),
        // Two that change places.
        ("local a, b = {}, {} for c = 1, 9 do a, b = b, a b[c] = a[c] + 1 end print(a, b)", "list list2 i"),
        // What is taken out says what was put in.
        ("local a = { 1, 2 } for _, b in a do x:FindFirstChild(b) end", "childNames _ childName"),
        ("local a = f() local b = a[1] x.Icon = b print(b)", "icons icon"),
        ("local a = f() for _, b in a do b:Destroy() end", "instances _ instance"),
        ("local a = table.create(5) for b = 1, 5 do a[b] = x.Slot end print(a)", "slots i"),
        ("for _, a in ipairs(gatherEmitters(x)) do print(a) end", "_ emitter"),
        ("local a = { ClassName = \"Maid\" } function a.f() end", "Maid"),
        ("local a = {} function a.f() end return { Penalty = a }", "Penalty"),
    ]);
}

#[test]
fn the_returned_table_is_the_module() {
    let source = "local a = {} function a.f() end return a";
    assert_eq!(run(source, Some("Combat/DamageService.lua"), false).names(), "DamageService");
    assert_eq!(run(source, None, false).names(), "Module");
    assert_eq!(words::script_module_hint("Shared/Net/init.lua").as_deref(), Some("Net"));
    assert_eq!(words::script_module_hint("init.server.lua"), None);
    assert_eq!(words::script_module_hint("LocalScript"), None);
    assert_eq!(words::script_module_hint("7.lua"), None);
    assert_eq!(run("local a = {} function a.f() end return table.freeze(a)", Some("Net"), false).names(), "Net");
    // A table made elsewhere is not the module.
    assert_eq!(run("local a = f() return a", Some("Net"), false).names(), "result");
}

// ---- uses

#[test]
fn a_parameter_is_what_it_is_stored_as() {
    check_all(&[
        ("function f(a) x.range = a end", "range"),
        ("function f(a) x._balance = a end", "balance"),
        ("function f(a) x.BackgroundColor3 = a end", "backgroundColor"),
        ("function f(a) return { width = a } end", "width"),
        ("function f(a) x.range = a or 5 end", "range"),
        ("function f(a) x.range = if a == nil then 5 else a end", "range"),
        ("function f(a) x.id = tonumber(a) end", "id"),
        ("function f(a) x.left = a x.right = a end", "p"),
        ("function f(a) x.Value = a end", "value"),
        ("function f(a, b) return { key = a, value = b } end", "key value"),
        ("function f(a, b, c) return { x = a, y = b, q = c } end", "x y p"),
        ("function f(a) x:SetAttribute(\"Level\", a) end", "level"),
        ("function f(a) assert(a, \"No serviceBag\") end", "serviceBag"),
        ("function f(a) return { onClose = a } end", "onClose"),
        ("function remove(a) print(a.pet) end", "p"),
        ("function f(a) x.EXTREMELY_DANGEROUS_usedAsValue = a end", "p"),
    ]);
}

#[test]
fn a_variable_is_the_argument_it_fills() {
    check_all(&[
        ("function f(a) x:FindFirstChild(a) end", "childName"),
        ("function f(a) x:FindFirstChild(a) x:GetAttribute(a) end", "p"),
        ("function f(a) x:TakeDamage(a) end", "amount"),
        ("function f(a) x:SetTeamColor(a) end", "teamColor"),
        ("function f(a) x:SetTeamColor(1, a) end", "p"),
        ("function f(a) Logger.Warn(a) end", "message"),
        ("function f(a, b) return math.random(a, b) end", "min max"),
        ("local floor = math.random function f(a, b) return floor(a, b) end", "random min max"),
        ("function f(a) x:HasTag(a) end", "tag"),
        ("function f(a, b) x:HasTag(a, b) end", "instance tag"),
        ("function f(a) x:FindFirstChild(a) a:Destroy() end", "instance"),
        ("local a = f(x) task.wait(a) task.wait(a)", "duration"),
    ]);
}

#[test]
fn a_variable_is_the_class_it_is_tested_for() {
    check_all(&[
        ("function f(a) return a:IsA(\"BasePart\") end", "part"),
        ("function f(a) return a:IsA(\"ParticleEmitter\") or a:IsA(\"Beam\") end", "effect"),
        ("function f(a) return a:IsA(\"BasePart\") or a:IsA(\"Sound\") end", "instance"),
        ("for _, a in x:GetDescendants() do print(a:IsA(\"BasePart\") or a:IsA(\"Sound\")) end", "_ descendant"),
        ("function f(a) return a:Dot(x) end", "vector"),
        ("function f(a) a:Disconnect() end", "connection"),
    ]);
}

#[test]
fn the_kind_of_a_parameter_nothing_names() {
    check_all(&[
        ("function f(a) a() end", "callback"),
        ("function f(a) for _, b in ipairs(a) do print(b) end end", "list _ item"),
        ("function f(a) a = a or {} print(a) end", "options"),
        ("function f(a) return { a.Rate or 60, a.Loop or false } end", "options"),
        ("local a = {} function a.new(b) return { rate = b.rate, loop = b.loop } end", "class options"),
        ("function f(a) return { rate = a.rate, loop = a.loop } end", "p"),
        ("function f(a) print(a.text, table.unpack(a)) end", "p"),
        ("function f(a) print(a.n, table.unpack(a)) end", "list"),
        ("x({ FocusLost = function(a) print(a) end })", "enterPressed"),
        ("local a = { Text = x, Visible = y } a.Activated = z f(a)", "props"),
        ("function f(a) print(a.stack or \"\") end", "p"),
        ("function f(a) a.Frame.Visible = true end", "gui"),
        ("function f(a) a.AnchorPoint = x a.Size = y end", "guiObject"),
        ("function f(a) return a * a end", "x"),
        ("function onRunning(a) return a * a end", "speed"),
        ("function f(a) return a.R + a.G + a.B end", "color"),
        ("function f(a) return a.X + a.Y end", "vector"),
        ("function f(a) return a.X + a.Y + a.Width end", "data"),
        ("local a = 0 function f(b) if os.clock() - a > b then a = os.clock() end end", "lastTime duration"),
        ("function easeOutQuad(a) return a * a end", "t"),
        ("function toQuart(a) return a * 2 end", "x"),
        ("function M.f(a) return x:IsKeyDown(a) end", "keyCode"),
        ("function M.step(a, b) x.Turn += (a - x.Turn) * b end", "p dt"),
        ("function f(a) return a == game.Players.LocalPlayer.UserId end", "userId"),
        ("local function f(a, b) return random:NextNumber(a, b) end f()", "f min max"),
        ("x:Observe({ \"Event\", \"GateOpen\" }, function(a) if a then f() end end)", "gateOpen"),
        ("x.observeTag(\"Gate\", function(a) if a then f() end end)", "flag"),
        ("local a = if x then 1 else -1 local b = y and -1 or 1 print(a, b)", "sign sign2"),
        ("local a = 1 - x.Alpha print(a, a)", "remaining"),
        ("local a = 360 / #x local b = 1 / y.TickRate print(a, b)", "step interval"),
        ("local a = x.CFrame.p print(a)", "position"),
        ("local a = math.floor(x() * 4) local b = math.max(y(), 1) local c = math.min(y(), z()) print(a, b, c)", "rounded clamped min"),
        ("local a = math.abs(x() - y()) print(a)", "difference"),
        ("function f(a) local b = a or 16 b += 1 print(b, a) end f(x.Speed)", "speed speed2"),
        ("function M.OutQuad(a, b, c, d) return c * (a / d) + b end", "t start change duration"),
        ("function M.inBack(a, b, c, d, e) return c * (a / d) * e + b end", "t start change duration overshoot"),
        ("function M.rollBack(a, b, c, d) return c * (a / d) + b end", "p p2 p3 p4"),
        ("function Update(a) x.Turn += a * 2 end", "dt"),
        ("function f(a) x.Elapsed += a end", "dt"),
        ("function f(a) x.Coins += a end", "amount"),
        ("local a = f() a()", "fn"),
        ("local a = f() print(t[a])", "key"),
        ("local a = x // 2 print(t[a])", "index"),
        ("function f(a) if typeof(a) == \"string\" then print(a) end end", "value"),
        ("function f(a) print(a.Character) end", "player"),
        ("function f(a) print(a.UserId) end", "player"),
        ("function f(a) print(a.One, a.Two, a.Three) end", "data"),
        ("function f(a) a.One = a.Two end", "state"),
        ("function f(a) print(a.UserInputType, a.KeyCode) end", "input"),
        ("function f(a) print(a.EasingStyle, a.EasingDirection, a.Time) end", "tweenInfo"),
        ("function f(a) print(a.EasingStyle, a.EasingDirection, a.Time, a.UserInputType, a.KeyCode) end", "data"),
    ]);
}

#[test]
fn a_recorded_type_names_what_nothing_else_does() {
    check("function f(a: vector3) print(a, a) end", "vector3");
    check("function f(a: vector3) x.Goal = a end", "goal");
}

#[test]
fn two_parameters_of_a_kind() {
    check("function f(a, b) return a.x * b.x + a.y * b.y end", "a b");
    check("function f(a, b) return a.x + b end", "p p2");
    // One has a name: the other is no `b` without an `a`.
    check("local function f(a, b) return g(a) * g(b) end print(f(x.Speed, 1), f(y.Speed, z()))", "f speed p");
    check("table.sort(x, function(p, q) return p.Order < q.Order end)", "a b");
}

#[test]
fn metamethods_and_events_say_what_they_pass() {
    check("setmetatable(x, { __newindex = function(a, b, c) rawset(a, b, c) end })", "self key value");
    check("setmetatable(x, { __add = function(a, b) return a.n + b end })", "a b");
    check("y.Heartbeat:Connect(function(a) print(a) end)", "dt");
    check("local function f(a, b) print(a, b) end y.InputBegan:Connect(f)", "f input gameProcessed");
    check("function g(a) print(a) end y.Climbing:connect(g)", "speed");
    check("y.OnClientEvent:Connect(function(a) print(a) end)", "p");
}

// ---- loops

#[test]
fn loops() {
    check_all(&[
        ("for a = 1, 3 do for b = 1, 3 do print(a, b) end end", "i j"),
        ("for a = 1, 3 do print(1) end", "_"),
        ("for a, b in ipairs(crops) do print(a, b) end", "i crop"),
        ("for a, b in pairs(x.Entries) do print(a, b) end", "k entry"),
        ("for a, b in x.status do print(a, b) end", "k v"),
        ("for a, b in x do print(a + 1, b) end", "i v"),
        ("for a, b in x:GetChildren() do print(a, b) end", "i child"),
        ("local ip = ipairs for a, b in ip(x:GetChildren()) do print(a, b) end", "ipairs i child"),
        ("for a, b in modulesByName do print(a, b) end", "k module"),
        ("for a, b in next, crops do print(a, b) end", "k crop"),
        ("for _, a in x do y:FindFirstChild(a) end", "_ childName"),
    ]);
}

// ---- links

#[test]
fn calls_name_parameters() {
    check_all(&[
        ("local function f(a) print(a) end f(x.PetData) f(y.PetData)", "f petData"),
        ("local function f(a) print(a) end f(x.PetData) f(y.Other)", "f p"),
        ("local function f(a) print(a) end f(x.OldTrack) f(y.NewTrack)", "f track"),
        ("local a = {} function a.f(b) print(b) end a.f(x.Track) local b = {} function b.f(c) print(c) end", "functions track functions2 p"),
        ("local function f(a) print(a) end f(x.PetData) f(g())", "f p"),
        // What was put back does not speak against what was written.
        ("local function f(a) print(a) end f(x.PetData) f!(y.Other)", "f petData"),
        ("local function f(a) print(a) f(a.Next) end f(x.PetData)", "f petData"),
        ("local function f(a) print(a) f(a.Goal) end", "f goal"),
        ("local function f(a) print(a) end f(Vector2.new(1, 2))", "f vector2"),
        ("local function f(a) x.goal = a end function g(b) f(b) end", "f goal goal"),
        ("local function f(a) x.goal = a end local b = g() f(b) print(b)", "f goal goal"),
    ]);
}

#[test]
fn functions_name_results() {
    check("local function f() local a = x.Track return a end local b = f() print(b)", "f track track");
    check(
        "local function f(a, b) return a:FindFirstChild(b) end local c = f(x, \"Drop\") print(c)",
        "f x childName drop",
    );
    check("local function f() return x.Track end local b = f() print(b)", "f track");
    check(
        "local a = {} a.__index = a function a:m() print(self.x) return x.Track end \
         function a:n() local b = self:m() print(b) end",
        "class self self track",
    );
    check("local function f() if y then return x.Track end return x.Other end local b = f() print(b)", "f result");
}

#[test]
fn the_name_of_a_required_thing() {
    check("local function f(a) return pcall(require, a) end f(\"bench\")", "f name");
    check("local function f(a) return require(a) end f(x)", "f moduleScript");
}

// ---- the learned table

#[test]
fn every_line_of_the_table_is_found() {
    let table = std::str::from_utf8(super::learned::TABLE).unwrap();
    for line in table.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        let found = super::learned::found(fields[0]);
        assert_eq!(found, Some((fields[1], fields[2].parse().unwrap())), "{line}");
        assert!(words::legal(fields[1].as_bytes()));
    }
}

#[test]
fn one_field_names_only_where_sources_agree_and_two_add_up() {
    check("function f(a) print(a.Position) end", "p");
    check("function f(a) print(a.Position, a.Position) end", "p");
    check("function f(a) print(a.Position, a.KeyCode) end", "input");
    check("function f(a) print(a.Max) end", "value");
    check("local function lerp(a, b, t) return a + (b - a) * t end print(lerp)", "lerp a b t");
}

// ---- spelling

#[test]
fn recorded_names_come_first() {
    check("local speed! = x.Humanoid print(speed)", "speed");
    // The guess yields to the function below it.
    check("local a = x:Clone() local function clone() return a end print(clone)", "clone2 clone");
    check("local a = x.Speed do local speed! = 1 print(speed, a) end", "speed2 speed");
}

#[test]
fn a_recorded_name_may_hide_one_that_is_done() {
    check("local x! = 1 print(x) local x! = 2 print(x)", "x x");
    check("local x! = 1 local function f() local x! = 2 print(x) end print(f, x)", "x f x");
    check("local x! = 1 local function f(a!) local x! = 2 print(x, a) end f(x)", "x f a x");
}

#[test]
fn guesses_never_hide_each_other() {
    check(
        "local a = x.Part do local b = y.Part print(b) end do local b = z.Part print(b) end print(a)",
        "part part2 part2",
    );
    check("do local a = x.Part print(a) end local b = y.Part print(b)", "part part");
    check("local a, b, c = M.Color, N.Color, O.Color print(a, b, c)", "Color color color2");
    check("local a, b, c = f() print(a, b, c) do local d = g() print(d) end local e = h() print(e)", "v v2 v3 result result");
}

/// A function that never reads the variable around it has its own names.
#[test]
fn a_function_starts_its_names_anew() {
    check("local a = x.Part local function f() local b = y.Part print(b) end print(f, a)", "part f part");
    check("local a = x.Part local function f(b) print(b:IsA(\"BasePart\")) end print(f, a)", "part f part");
    // It reads that before, or behind, or in a function of its own.
    for source in [
        "local a = x.Part local function f() print(a) local b = y.Part print(b) end print(f)",
        "local a = x.Part local function f() do local b = y.Part print(b) end print(a) end print(f)",
        "local a = x.Part local function f() g(function() print(a) end) local b = y.Part print(b) end print(f)",
    ] {
        check(source, "part f part2");
    }
    // The name of a function means the function everywhere.
    check("local function clone(a) print(a) end local function f() local b = x:Clone() print(b) end print(f)", "clone p f clone2");
}

#[test]
fn a_global_keeps_its_name_only_where_it_is_used() {
    check("local a = x.foo print(foo, a)", "foo2");
    check("print(foo) local a = x.foo print(a)", "foo");
    check("local function f() print(f) end foo = f", "f");
    check("local a = x.math print(a)", "Math");
    check("local a = x.type print(a)", "kind");
    check("local a = type print(a)", "type");
    check("local a = x.types print(a)", "types");
}

#[test]
fn a_taken_name_is_told_apart_by_what_it_belongs_to() {
    check("local a = x.light local b = self._light print(a, b)", "light _light");
    check(
        "local a = x.RootPart local b = x.Position local c = a.Position print(a, b, c)",
        "rootPart position rootPartPosition",
    );
    check("local a = x.Folder local b = a and a:FindFirstChild(\"Client\") print(a, b)", "folder folderClient");
    check("local a = x.ClientModel local b = x.Model local c = a.Model print(a, b, c)", "clientModel model model2");
}

#[test]
fn the_head_of_a_script_keeps_the_spelling_of_members() {
    check(
        "local a = game:GetService(\"ReplicatedStorage\") local b = a:WaitForChild(\"Shared\") print(b)",
        "ReplicatedStorage Shared",
    );
    check("local a = Enum.KeyCode print(a)", "KeyCode");
    check("local a = x.Humanoid print(a)", "humanoid");
    check("local function f() local a = Enum.KeyCode print(a) end f()", "f keyCode");
}

#[test]
fn what_nothing_reads() {
    check_all(&[
        ("local a, b = f() print(b)", "_ v"),
        ("function f(a, b) return b end", "_ p"),
        ("local a = f()", "_"),
        ("local a = require(script.Maid)", "Maid"),
        ("local function f() local a = x.Player end f()", "f _player"),
        ("local function f() local a = Vector2.new(1, 2) end f()", "f _"),
        // The script has a `_` of its own.
        ("local a, b = f() print(b, _)", "v v2"),
    ]);
}

#[test]
fn no_name_twice_in_a_file() {
    let unique = |source| run(source, None, true).names();
    assert_eq!(unique("do local a = x.Part print(a) end local b = y.Part print(b)"), "part part2");
    // The variables of loops may come again, but not after another variable had the name.
    assert_eq!(unique("for a = 1, 2 do print(a) end for b = 1, 2 do print(b) end"), "i i");
    assert_eq!(unique("for _, a in x do print(a) end local b = y + 1 print(b)"), "_ v v2");
}

#[test]
fn spellings() {
    for (raw, expected) in [
        ("UIListLayout", "uiListLayout"),
        ("ID", "id"),
        ("IDs", "ids"),
        ("NPCsFolder", "npcsFolder"),
        ("CFrame", "cframe"),
        ("UDim2", "udim2"),
        ("DEFAULT_BRUSH", "DEFAULT_BRUSH"),
        ("HTTP2", "HTTP2"),
        ("MAX_retryCount", "MAX_retryCount"),
        ("_queuedReject", "queuedReject"),
        ("_x", "_x"),
        ("2d", "_2d"),
        ("a b", "ab"),
    ] {
        assert_eq!(words::camel(raw).as_deref(), Some(expected), "{raw}");
    }
    for raw in ["", "end", "self", "_", "%"] {
        assert_eq!(words::camel(raw), None, "{raw}");
    }
    for (many, one) in [
        ("crops", Some("crop")),
        ("entries", Some("entry")),
        ("status", None),
        ("movies", None),
        ("boxes", Some("box")),
        ("sizes", Some("size")),
        ("promises", Some("promise")),
        ("houses", Some("house")),
        ("statuses", Some("status")),
        ("classes", Some("class")),
        ("children", Some("child")),
        ("boneMatrices", Some("boneMatrix")),
        ("hiddenProps", Some("hiddenProp")),
        ("gamePhysics", None),
        ("MAIL_KEYS", Some("mailKey")),
        ("pointList", Some("point")),
        ("zoneIdToZoneObj", Some("zoneObj")),
    ] {
        let mut name = String::new();
        let found = words::write_element(many, &mut name).then_some(name.as_str());
        assert_eq!(found, one, "{many}");
    }
    assert!(words::builtin(w::math) && !words::builtin(w::task));
    // Longer than any name.
    check(
        concat!(
            "local a = x.",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa print(a)"
        ),
        "v",
    );
}

/// The checks do not depend on the rules they check.
#[test]
fn misread_names_are_found() {
    for (source, names, found) in [
        ("local a = 1 local b = 2 print(a, b)", [Some("x"), Some("x")], "x stands behind another"),
        ("local a = 1 print(foo, a)", [Some("foo"), None], "foo is a global behind a variable"),
        ("local a = 1 print(a)", [Some("end"), None], "end is no name"),
        ("local a = 1 local b = 2 print(b)", [Some("x"), Some("x")], ""),
        ("local function a() print(foo) end", [Some("foo"), None], "foo is a global behind a variable"),
    ] {
        let mut program = parse(source);
        let of = names
            .iter()
            .flatten()
            .map(|name| {
                program.tree.texts.push(name);
                Text((program.strings.len() + program.tree.texts.len()) as u32 - 1)
            })
            .collect();
        assert_eq!(misread(&program.tree, &Names { of, ..Names::default() }, &program.strings).join("; "), found, "{source}");
    }
}

/// Whatever a program has many of, the time stays in proportion.
#[test]
fn thousands_of_everything() {
    let many = |count: usize, one: &str| one.repeat(count);
    let done = run(many(20_000, "local a = f() print(a) ").leak(), None, false);
    assert!(done.names().ends_with("result19999 result20000"));
    for source in [
        many(20_000, "local a! = f() print(a) "),
        "local t = {} ".to_owned() + &many(20_000, "local a = x.Part t[a] = a "),
        "local function f(p) return p end ".to_owned() + &many(20_000, "local a = f(x.Part) print(a) "),
        "local function f(p) ".to_owned()
            + &many(10_000, "if p then return p.Part end ")
            + "end "
            + &many(10_000, "local a = f(x) print(a) "),
        "local T = {} T.__index = T ".to_owned() + &many(10_000, "function T.a(p) p:a() end ") + "setmetatable({}, T)",
        many(10_000, "do local T = {} T.__index = T function T.a(p) p.b = 1 end setmetatable({ c = 1 }, T) end "),
        many(10_000, "foo = function(p) return math.floor(p) end "),
        "local a = 0 ".to_owned() + &many(20_000, "a = a + x "),
        "local a = 0 ".to_owned() + &many(20_000, "for i = 1, 2 do local j = 1 while t[j] do j += 1 end end "),
        many(150, "local function f(p) ") + "print(p) " + &many(150, "f(x.Part) end "),
        "local a = ".to_owned() + &many(20_000, "x + ") + "x",
    ] {
        let source: &str = source.leak();
        let took = run(source, None, false).took;
        println!("{took:?} {}", &source[..60]);
        assert!(took.as_secs() < 2, "{took:?} {}", &source[..60]);
    }
}

// ---- methods

#[track_caller]
fn check_methods(source: &'static str, expected: &str) {
    assert_eq!(run(source, None, false).methods(), expected, "{source}");
}

#[test]
fn methods_are_known_by_their_calls() {
    check_methods("local T = {} function T.m(a) print(a) end T:m()", "m");
    check_methods("local T = {} function T.m(a) print(a) end T:m() T.m(1)", "");
    check_methods("local T = {} function T.a(p) p:b() end function T.b(p) print(p) end", "a b");
    check_methods("local T, U = {}, {} function T.a(p) p:b() end function U.b(p) print(p) end", "");
    check_methods("local T = { x = 0 } function T.m(a) a.x = 1 end", "m");
    check_methods("local T = { _x = 0 } function T.m(a) print(a._x) end", "m");
    // A utility of the table, whatever it does to what it is given.
    check_methods("local T = {} function T.m(a) a.Health = 1 end T.m(x.Humanoid)", "");
    check_methods("local T = {} function T.m(a) a:Destroy() end", "");
    check_methods("local T = {} function T.m(a) print(a.Position) end", "");
}

#[test]
fn a_class_tells_its_methods() {
    let class = "local T = {} T.__index = T function T.new(a) return setmetatable({ width = a }, T) end \
        function T.isGlue(a) return false end function T.wide(a) return a.width end function T.get(a, b) return a[b] end \
        function T.fromKey(a) return a.key end function T.__tostring(a) return a.width end function T.__eq(a, b) return a.width == b.width end \
        function T.touch(a) a.width = 1 end";
    check_methods(class, "isGlue wide get __tostring touch");
    check("local T = X:extend(\"Button\") function T.render(a) return f(a.props) end", "Button self");
    check_methods("local T = X:extend(\"Button\") function T.getDerivedStateFromProps(a) return a end", "");
}

#[test]
fn what_cannot_be_self() {
    // Stored into.
    check_methods("local T = { x = 0 } function T.m(a) a.x = 1 a = 2 end", "");
    // Recorded with another name.
    check_methods("local T = { x = 0 } function T.m(a!) a.x = 1 end", "");
    // The script has a global of that name.
    check_methods("local T = { x = 0 } function T.m(a) a.x = 1 print(self) end", "");
    // A method inside that uses the outer object.
    check_methods("local T = { x = 0 } function T.m(a) a.x = 1 function T.n(b) b.x = a end end", "m");
    check("local T = { x = 0 } function T.m(a) a.x = 1 function T.n(b) b.x = a end end", "v self p");
    // Another thing has a method of that name.
    check_methods("local S = game:GetService(\"StarterGui\") function shared.SetCore(a) S:SetCore(\"A\", 1) f(a) end", "");
    // No colon can stand before a computed place, nor in a table.
    check("t[k].m = function(a) a._x = 1 end return { n = function(a) a:n() end }", "self self");
    check_methods("t[k].m = function(a) a._x = 1 end return { n = function(a) a:n() end }", "");
}

#[test]
fn objects_of_constructors() {
    check("local T = {} function T.new() local a = setmetatable({}, T) return a end", "class self");
    check("local T = {} function T.new() local a = {} a.x = 1 return setmetatable(a, T) end", "class self");
    check("local a = setmetatable({}, T) return f(a)", "object");
}

/// `setHidden(true)`: only the function knows what is true.
#[test]
fn a_flag_is_the_state_its_function_sets() {
    let names = |source| run_typed(source, None, false, &[&[LBC_TYPE_ANY, LBC_TYPE_BOOLEAN, LBC_TYPE_ANY]]).names();
    assert!(names("function setCursorHidden(a, b, c) f(a, b, c) end").contains(" hidden "));
    assert!(names("function ToggleEffects(a, b, c) f(a, b, c) end").contains(" enabled "));
    assert!(!names("function setCursor(a, b, c) f(a, b, c) end").contains(" cursor "));
    check("function set_rate(a) f(a) end", "rate");
    check("local T = {} local a = false function T.IsReady() return a end function T.f() a = g() end", "functions isReady");
    check("function settle(a) f(a) end", "p");
}

/// Luau records a table for the `self` nobody wrote, and nothing for one that
/// was written without a type.
#[test]
fn a_written_self_gets_a_colon_too() {
    let source = "local T = { x = 0 } function T.m(a, b) a.x = b end";
    for first in [LBC_TYPE_TABLE, LBC_TYPE_ANY] {
        assert_eq!(run_typed(source, None, false, &[&[first, LBC_TYPE_NUMBER]]).methods(), "m");
    }
}

// ---- types

#[test]
fn recorded_types_are_written_where_they_are_whole() {
    let optional = LBC_TYPE_BOOLEAN | LBC_TYPE_OPTIONAL_BIT;
    let done = run_typed("function f(a, b, c) end", None, false, &[&[optional, LBC_TYPE_TABLE, LBC_TYPE_VECTOR]]);
    let types = done.program.tree.locals.iter().map(|local| match local.annotation {
        0 => "",
        text => done.text(Text(text - 1)),
    });
    assert_eq!(types.collect::<Vec<_>>(), ["boolean?", "", "Vector3"]);
    // A count that does not fit says nothing.
    let done = run_typed("function f(a, b) end", None, false, &[&[LBC_TYPE_NUMBER]]);
    assert!(done.program.tree.locals.iter().all(|local| local.annotation == 0));
}

#[track_caller]
fn check_returns(source: &'static str, expected: &str) {
    assert_eq!(run(source, None, false).returns(1), expected, "{source}");
}

#[test]
fn results_are_typed_only_if_every_way_out_proves_it() {
    for (body, expected) in [
        ("function f(a) return a == 1 end", "boolean"),
        ("function f(a) if a then return 1 end return \"x\" end", "number | string"),
        ("function f(a) if a then return 1 end end", ""),
        ("function f(a) if a then return 1, nil end return \"x\", true end", "(number | string, boolean?)"),
        ("function f(a) if a then return 1 end return 1, 2 end", ""),
        ("function f(a) while true do return 1 end end", ""),
        ("function f(a) print(a) end", ""),
        ("function f(count) return count + 1 end", ""),
        ("function f() return 1 + 2 end", "number"),
        ("function f(a) return a .. \"x\" end", ""),
        ("function f(a) return tostring(a) .. \"x\" end", "string"),
        ("function f(a) return tostring(a):lower() end", "string"),
        ("function f(a) return math.floor(a) end", "number"),
        ("function f(a) return Vector3.new(a) end", "Vector3"),
        ("function f(a) return select(\"#\", a) end", "number"),
        ("function f(a) return select(1, a) end", ""),
        ("function f(a) return if a then 1 elseif b then nil else true end", "boolean | number | nil"),
        ("function f(a) return a and 1 end", ""),
        ("function f(a) return a == 1 or \"a\" end", "boolean | string"),
        ("x(function(a) return a == 1 end)", ""),
        ("x(function(a) print(a) return a == 1 end)", "boolean"),
    ] {
        check_returns(body, expected);
    }
    // Somebody else's functions prove nothing.
    check_returns("function f(a) return math.floor(a) end math = x", "");
    check_returns("function f(a) return math.floor(a) end getfenv()", "");
}

/// Nothing says what these hold: the kind of a table still tells it apart from
/// a number, and so does what a loop or a field calls the things in it.
#[test]
fn a_table_nothing_names_is_called_by_its_kind() {
    check_all(&[
        ("local a = { 38, 32 } print(a[f()])", "list"),
        ("local a = table.freeze({ 1, 2 }) print(a[f()])", "list"),
        ("local a = { 0.1, 0.4 } x.Transparency = a[f()]", "transparencies"),
        ("local a = { Cat = \"1\", Dog = \"2\" } x.Image = a[f()] or \"3\"", "images"),
        ("local a = { \"Top\", \"Left\" } for _, b in a do x[b].f() end", "keys _ key"),
        ("local a = { x.f(), 1 } for _, b in a do print(b.z) end", "list _ item"),
        ("local a = {} a[f()] = g() print(a[f()])", "dict"),
        ("local a = {} a[x.Name] = g() local b = x.Name print(a[b])", "byName name"),
        ("local a = { Head = true, Torso = true } print(a[x.Name])", "nameSet"),
        ("local a = { Head = true } print(a[f()])", "set"),
        ("local a = {} a.go = function() end a.stop = function() end x(a)", "functions"),
        ("local Internal = require(x.Internal) local a = {} a[Internal] = g() print(a[Internal])", "Internal dict"),
        // Cleared by a new one.
        ("local a = {} a[x.Name] = g() local function f() a = {} end f()", "byName f"),
        ("local a = x:FindFirstChild(y) if not a then a = Instance.new(\"Folder\") end print(a)", "folder"),
        // A record, not a list.
        ("local a = {} a[1] = f() a.kind = g() x(a)", "v"),
    ]);
}

#[test]
fn a_parameter_nothing_names_is_called_by_what_is_asked_of_it() {
    check_all(&[
        ("function f(a) if a then g() end end", "flag"),
        ("function f(a) if a == \"Sword\" then g() end end", "kind"),
        ("function f(a) g(a[h()]) end", "dict"),
        ("function f(a) g(a[x.Name]) end", "byName"),
        // Only the module that has the key knows what is under it.
        ("local Internal = require(x.Internal) function f(a) g(a[Internal]) end", "Internal p"),
        ("function f(a) if a then g(a) end end", "p"),
    ]);
}

/// What a function of the script gives is told by its name, if that is no verb,
/// or by the one text it is given.
#[test]
fn what_a_function_of_the_script_gives() {
    check_all(&[
        ("local function plotOf(a) end local b = plotOf(x) print(b.z)", "plotOf _ plot"),
        ("local function localRoot() end local a = localRoot() print(a.z)", "localRoot localRoot2"),
        ("local function attr(a, b) end local c = attr(\"FADE_TIME\", 1) print(c)", "attr _ _ fadeTime"),
        ("local function deepCopy(a) end local b = deepCopy(\"hello\") print(b)", "deepCopy _ copy"),
        ("local function hivePhase(a) end local b = hivePhase(x) if b == \"Idle\" then f() elseif b == \"Busy\" then g() end", "hivePhase _ hivePhase2"),
        ("local function rgbToLuv(a) end local b = rgbToLuv(x) print(b)", "rgbToLuv _ result"),
        ("local function vec(a) end local b = vec(x) print(b)", "vec _ result"),
    ]);
}

#[test]
fn a_start_a_length_and_a_key_everybody_knows() {
    check_all(&[
        ("local a, b = f() - 1, f() + 1 for c = a, b do x(c) end", "start limit i"),
        ("local a = math.sqrt(x.X * x.X + x.Z ^ 2) print(a)", "length"),
        ("local Data = require(x.Data) local a = x[Data] print(a.z)", "Data data"),
        ("local a = require(x.GlobalConfig).get() print(a.z)", "globalConfig"),
        ("local function f(a) return { hidden = not not a } end", "f hidden"),
        ("for a in string.gmatch(x, \"%a+\") do print(a) end for b in x:gmatch(\".\") do print(b) end", "match match"),
        ("local a = {} for _, b in x do a[b.z] = (a[b.z] or 0) + 1 end print(a)", "counts _ v"),
        ("function f(a) return (x.Position - y.Position).Magnitude <= a end", "maxDistance"),
        ("local a = x.GameId == y.staging_game_id print(a)", "isStagingGame"),
        ("local a = x.player == LocalPlayer print(a)", "flag"),
        ("local a = f() and \"x\" or \"\" print(a)", "text"),
        ("local a if f() then a = \"x\" elseif g() then a = \"y\" end print(a)", "text"),
        ("local a = f() and \"x\" or 1 print(a)", "v"),
        ("local a = {} for b in x do table.insert(a, b) end print(#a)", "keys key"),
    ]);
}

/// Whatever a key, a method or a text is, taking it apart for a name does not
/// fail: `data["123"]` has no first letter.
#[test]
fn no_word_is_too_odd() {
    let parts = ["", "a", "B", "1", "_", "-", "é", "s", "is", "get", "On", "By", "To", "Id", "Data", "List", "MAX"];
    let count = parts.len();
    for at in 0..count.pow(3) {
        let word = [at / count / count, at / count % count, at % count].map(|part| parts[part]).concat();
        let mut source = format!(
            "local a = x[\"{word}\"] print(a) for _, b in x[\"{word}\"] do print(b.z) end \
             local c = x:Get(\"{word}\") print(c) local d = f(\"{word}\") print(d) local e = {{}} e[\"{word}\"] = 1 print(e) \
             local g = {{ \"{word}\", \"{word}\" }} print(g[f()]) x[\"{word}\"] = function(h) print(h) end \
             local i = x[\"{word}\"].Name print(i) local j = #x[\"{word}\"] print(j)"
        );
        if crate::engine::program::is_name(word.as_bytes()) {
            source += &format!(" local k = x.{word}(1) print(k) x.{word}:Connect(function(l) print(l) end) local m = x:{word}() print(m)");
        }
        run(Box::leak(source.into_boxed_str()), None, false);
    }
}
