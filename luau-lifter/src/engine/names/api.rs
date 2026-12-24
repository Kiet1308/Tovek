//! What Luau and Roblox document: how the arguments of their functions and the
//! results of a call are called. A script can hide any of these functions, so
//! the words only name; nothing is concluded from them.

use super::{
    pool::Word,
    vocabulary::{self as w, KNOWN},
};

/// What an event passes to the function connected to it; `""` where the word
/// would say too much. Overloaded events (`Changed`, `OnClientEvent`) are not here.
pub(super) fn event_parameters(event: Word) -> &'static [Word] {
    match event {
        w::Heartbeat | w::RenderStepped | w::PreSimulation | w::PostSimulation | w::PreRender
        | w::PreAnimation => &[w::dt],
        w::Stepped => &[w::time, w::dt],
        w::InputBegan | w::InputEnded | w::InputChanged => &[w::input, w::gameProcessed],
        w::ChildAdded | w::ChildRemoved => &[w::child],
        w::DescendantAdded | w::DescendantRemoving => &[w::descendant],
        w::AncestryChanged => &[w::NOTHING, w::parent],
        w::CharacterAdded | w::CharacterRemoving | w::CharacterAppearanceLoaded => &[w::character],
        w::PlayerAdded | w::PlayerRemoving => &[w::player],
        w::Triggered => &[w::player],
        w::PromptTriggered => &[w::prompt, w::player],
        w::Touched | w::TouchEnded => &[w::otherPart],
        // A remote's first argument on the server is who fired it.
        w::OnServerEvent => &[w::player],
        w::Seated => &[w::active, w::seatPart],
        w::Jumping | w::FreeFalling | w::GettingUp | w::Ragdoll | w::PlatformStanding | w::FallingDown => &[w::active],
        w::Running | w::Climbing | w::Swimming => &[w::speed],
        w::StateChanged => &[w::oldState, w::newState],
        w::HealthChanged => &[w::health],
        w::MoveToFinished => &[w::reached],
        w::AnimationPlayed => &[w::animationTrack],
        w::KeyframeReached => &[w::keyframeName],
        w::GamepadConnected | w::GamepadDisconnected => &[w::gamepad],
        w::LastInputTypeChanged => &[w::lastInputType],
        w::FocusLost => &[w::enterPressed, w::inputObject],
        w::TouchPinch => &[w::touchPositions, w::scale, w::velocity, w::state, w::gameProcessed],
        w::TouchPan => &[w::touchPositions, w::totalTranslation, w::velocity, w::state, w::gameProcessed],
        w::TouchTap => &[w::touchPositions, w::gameProcessed],
        w::MessageOut => &[w::message, w::messageType],
        w::AttributeChanged => &[w::attribute],
        w::Chatted => &[w::message, w::recipient],
        w::MouseEnter | w::MouseLeave | w::MouseMoved | w::MouseButton1Down | w::MouseButton1Up | w::MouseButton2Down
        | w::MouseButton2Up | w::MouseWheelForward | w::MouseWheelBackward => &[w::x, w::y],
        w::Activated => &[w::inputObject, w::clickCount],
        w::TextBoxFocused | w::TextBoxFocusReleased => &[w::textBox],
        w::PromptPurchaseFinished => &[w::player, w::assetId, w::isPurchased],
        w::PromptGamePassPurchaseFinished => &[w::player, w::gamePassId, w::wasPurchased],
        w::PromptProductPurchaseFinished => &[w::userId, w::productId, w::isPurchased],
        w::Equipped => &[w::mouse],
        w::PlayerMembershipChanged => &[w::player],
        _ => &[],
    }
}

/// The same for a signal a method gives.
pub(super) fn signal_parameters(method: Word) -> &'static [Word] {
    match method {
        w::GetInstanceAddedSignal | w::GetInstanceRemovedSignal => &[w::instance],
        _ => &[],
    }
}

/// The role of each argument of a method, by its name and how many arguments
/// the call passes. Names other classes use for something else are left out.
pub(super) fn method_arguments(method: Word, count: usize) -> &'static [Word] {
    match (method, count) {
        (w::FindFirstChild, 1) | (w::WaitForChild, 1) => &[w::childName],
        (w::GetAttribute, 1) => &[w::attributeName],
        (w::FireClient | w::InvokeClient, _) => &[w::player],
        (w::GetPlayerFromCharacter, _) => &[w::character],
        (w::IsDescendantOf, _) => &[w::ancestor],
        (w::IsAncestorOf, _) => &[w::descendant],
        (w::LoadAnimation, _) => &[w::animation],
        (w::PivotTo | w::SetPrimaryPartCFrame, _) => &[w::cframe],
        (w::MoveTo, _) => &[w::position],
        (w::IsA | w::FindFirstChildOfClass | w::FindFirstChildWhichIsA | w::FindFirstAncestorOfClass
            | w::FindFirstAncestorWhichIsA, _) => &[w::className],
        (w::GetPropertyChangedSignal, _) => &[w::propertyName],
        (w::FindFirstAncestor, _) => &[w::ancestorName],
        (w::GetService, _) => &[w::serviceName],
        (w::JSONDecode, _) => &[w::json],
        (w::HasTag | w::AddTag | w::RemoveTag, 1) => &[w::tag],
        // The method of an instance, and the one of CollectionService.
        (w::HasTag | w::AddTag | w::RemoveTag, 2) => &[w::instance, w::tag],
        (w::GetTagged, _) => &[w::tag],
        (w::Raycast, _) => &[w::origin, w::direction, w::raycastParams],
        (w::BulkMoveTo, _) => &[w::parts, w::cframes],
        (w::Lerp | w::lerp, 2) => &[w::NOTHING, w::alpha],
        (w::ScaleTo, 1) => &[w::scale],
        (w::GetAttributeChangedSignal, 1) => &[w::attributeName],
        (w::ToObjectSpace | w::ToWorldSpace, 1) => &[w::cframe],
        (w::NextNumber | w::NextInteger, 2) => &[w::min, w::max],
        (w::IsKeyDown, 1) => &[w::keyCode],
        (w::IsMouseButtonPressed, 1) => &[w::userInputType],
        (w::QueryDescendants, 1) => &[w::selector],
        (w::TakeDamage, 1) => &[w::amount],
        (w::rep, 1) => &[w::count],
        (w::Kick, 1) => &[w::message],
        (w::AdjustSpeed, 1) => &[w::speed],
        (w::AdjustWeight, _) => &[w::weight, w::fadeTime],
        (w::WaitForChild, 2) => &[w::childName, w::timeout],
        (w::FindFirstChild, 2) => &[w::childName, w::recursive],
        (w::SetAttribute, 2) => &[w::attributeName, w::NOTHING],
        (w::AddItem, 2) => &[w::NOTHING, w::lifetime],
        (w::ApplyImpulse | w::ApplyAngularImpulse, 1) => &[w::impulse],
        (w::GetPlayerByUserId | w::GetNameFromUserIdAsync | w::GetHumanoidDescriptionFromUserId, 1) => &[w::userId],
        (w::GetUserThumbnailAsync, 3) => &[w::userId, w::thumbnailType, w::thumbnailSize],
        (w::UserOwnsGamePassAsync, 2) => &[w::userId, w::gamePassId],
        (w::PromptGamePassPurchase, 2) => &[w::player, w::gamePassId],
        (w::PromptProductPurchase, _) => &[w::player, w::productId],
        (w::PlayerOwnsAsset, 2) => &[w::player, w::assetId],
        (w::GetProductInfo, _) => &[w::assetId, w::infoType],
        (w::GetRankInGroup | w::GetRoleInGroup | w::IsInGroup, 1) => &[w::groupId],
        (w::SetCore, 2) => &[w::coreName, w::NOTHING],
        (w::SetCoreGuiEnabled, 2) => &[w::coreGuiType, w::enabled],
        (w::BindToRenderStep, 3) => &[w::name, w::priority, w::callback],
        (w::UnbindFromRenderStep, 1) => &[w::name],
        (w::BindAction, _) => &[w::actionName, w::callback, w::createTouchButton],
        (w::UnbindAction, 1) => &[w::actionName],
        (w::SetNetworkOwner, 1) => &[w::player],
        (w::GetPartBoundsInBox, _) => &[w::cframe, w::size, w::overlapParams],
        (w::GetPartBoundsInRadius, _) => &[w::position, w::radius, w::overlapParams],
        (w::GetPartsInPart, _) => &[w::part, w::overlapParams],
        (w::Blockcast, _) => &[w::cframe, w::size, w::direction, w::raycastParams],
        (w::Spherecast, _) => &[w::position, w::radius, w::direction, w::raycastParams],
        (w::WorldToViewportPoint | w::WorldToScreenPoint, 1) => &[w::worldPoint],
        (w::ViewportPointToRay | w::ScreenPointToRay, _) => &[w::x, w::y, w::depth],
        (w::GetDataStore | w::GetOrderedDataStore, _) => &[w::name, w::scope],
        (w::SetAsync, _) => &[w::key, w::value],
        (w::UpdateAsync, 2) => &[w::key, w::transform],
        (w::RemoveAsync | w::GetAsync, 1) => &[w::key],
        (w::IncrementAsync, _) => &[w::key, w::delta],
        (w::JSONEncode, 1) => &[w::value],
        (w::Emit, 1) => &[w::count],
        (w::ChangeState, 1) => &[w::state],
        (w::SetStateEnabled, 2) => &[w::state, w::enabled],
        (w::EquipTool, 1) => &[w::tool],
        (w::AddAccessory, 1) => &[w::accessory],
        (w::ApplyDescription, 1) => &[w::description],
        (w::GetTextSize, 4) => &[w::text, w::fontSize, w::font, w::frameSize],
        (w::FilterStringAsync, _) => &[w::text, w::userId],
        (w::PreloadAsync, _) => &[w::contentIds, w::callback],
        (w::FindPartOnRayWithIgnoreList, _) => &[w::ray, w::ignoreList],
        (w::FindPartOnRay, _) => &[w::ray, w::ignoreDescendantsInstance],
        (w::CreatePath, 1) => &[w::agentParameters],
        (w::Teleport, _) => &[w::placeId, w::player],
        (w::TeleportAsync, _) => &[w::placeId, w::players, w::teleportOptions],
        _ => &[],
    }
}

/// The same for a library or a Roblox type; `""` is no library.
pub(super) fn library_arguments(library: Word, member: Word, count: usize) -> &'static [Word] {
    match (library, member, count) {
        (w::buffer, ..) => buffer_arguments(member),
        (w::math, w::clamp, _) => &[w::value, w::min, w::max],
        (w::task, w::wait, _) => &[w::duration],
        (w::task, w::delay, _) => &[w::duration, w::callback],
        (w::task, w::spawn | w::defer, _) | (w::coroutine, w::wrap | w::create, _) => &[w::callback],
        (w::string, w::format, _) => &[w::formatString],
        (w::Instance, w::new, _) => &[w::className, w::parent],
        (w::CFrame, w::new, 1) => &[w::position],
        (w::NOTHING, w::unpack, 3) | (w::table, w::unpack, 3) => &[w::list, w::first, w::last],
        (w::NOTHING, w::ipairs | w::unpack, _) => &[w::list],
        (_, w::createElement, _) => &[w::NOTHING, w::props, w::children],
        (w::NOTHING, w::error, _) => &[w::message],
        (w::NOTHING, w::require, _) => &[w::moduleScript],
        (w::NOTHING, w::pcall | w::xpcall, _) => &[w::callback],
        (w::math, w::random, 2) => &[w::min, w::max],
        (w::math, w::rad, 1) => &[w::degrees],
        (w::math, w::deg, 1) => &[w::radians],
        (w::math, w::sin | w::cos | w::tan, 1) => &[w::angle],
        (w::math, w::atan2, 2) => &[w::y, w::x],
        (w::math, w::pow, 2) => &[w::base, w::exponent],
        (w::string, w::rep, 2) => &[w::text, w::count],
        (w::string, w::split, _) => &[w::text, w::separator],
        (w::string, w::find | w::r#match | w::gmatch, _) => &[w::text, w::pattern],
        (w::string, w::gsub, _) => &[w::text, w::pattern, w::replacement],
        (w::string, w::len | w::lower | w::upper | w::sub | w::byte | w::reverse, _) => &[w::text],
        (w::table, w::remove, 2) | (w::table, w::insert, 3) => &[w::list, w::index],
        (w::table, w::concat, 2) => &[w::list, w::separator],
        (w::table, w::sort, 2) => &[w::list, w::comparator],
        (w::table, w::create, _) => &[w::count],
        (w::coroutine, w::resume | w::close | w::status, _) | (w::task, w::cancel, _) => &[w::thread],
        (w::os, w::date, 2) => &[w::format, w::time],
        (w::Vector3, w::new, 3) | (w::CFrame, w::new, 3) => &[w::x, w::y, w::z],
        (w::Vector2, w::new, 2) => &[w::x, w::y],
        (w::UDim2, w::new, 4) => &[w::xScale, w::xOffset, w::yScale, w::yOffset],
        (w::UDim2, w::fromScale, 2) => &[w::xScale, w::yScale],
        (w::UDim2, w::fromOffset, 2) => &[w::xOffset, w::yOffset],
        (w::UDim, w::new, 2) => &[w::scale, w::offset],
        (w::Color3, w::fromRGB, 3) => &[w::red, w::green, w::blue],
        (w::Color3, w::new, 3) => &[w::r, w::g, w::b],
        (w::Color3, w::fromHSV, 3) => &[w::hue, w::saturation, w::value],
        (w::CFrame, w::Angles | w::fromEulerAnglesXYZ | w::fromOrientation, 3) => &[w::rx, w::ry, w::rz],
        (w::CFrame, w::lookAt, _) => &[w::position, w::target],
        // `table.clear` and `table.freeze` take a dictionary just as well.
        (w::table, w::insert | w::remove | w::sort | w::concat | w::unpack | w::find | w::maxn, _) => &[w::list],
        (w::TweenInfo, w::new, _) => {
            &[w::duration, w::easingStyle, w::easingDirection, w::repeatCount, w::reverses, w::delayTime]
        }
        (w::NumberRange, w::new, 2) => &[w::min, w::max],
        (w::Ray, w::new, 2) => &[w::origin, w::direction],
        (w::Random, w::new, 1) => &[w::seed],
        (w::NumberSequenceKeypoint, w::new, _) => &[w::time, w::value, w::envelope],
        (w::ColorSequenceKeypoint, w::new, 2) => &[w::time, w::color],
        _ => &[],
    }
}

fn buffer_arguments(member: Word) -> &'static [Word] {
    match member {
        w::create => &[w::size],
        w::fromstring => &[w::str],
        w::len | w::tostring => &[w::buf],
        w::readi8 | w::readu8 | w::readi16 | w::readu16 | w::readi32 | w::readu32
        | w::readf32 | w::readf64 | w::readinteger => &[w::buf, w::offset],
        w::writei8 | w::writeu8 | w::writei16 | w::writeu16 | w::writei32 | w::writeu32
        | w::writef32 | w::writef64 | w::writeinteger => &[w::buf, w::offset, w::value],
        w::readstring => &[w::buf, w::offset, w::count],
        w::writestring => &[w::buf, w::offset, w::str, w::count],
        w::readbits => &[w::buf, w::bitOffset, w::bitCount],
        w::writebits => &[w::buf, w::bitOffset, w::bitCount, w::value],
        w::fill => &[w::buf, w::offset, w::value, w::count],
        w::copy => &[w::target, w::targetOffset, w::source, w::sourceOffset, w::count],
        _ => &[],
    }
}

/// What a method with several results gives.
pub(super) fn method_results(method: Word) -> &'static [Word] {
    match method {
        w::ToOrientation | w::ToEulerAnglesYXZ | w::ToEulerAnglesXYZ | w::ToEulerAngles | w::toEulerAnglesYXZ | w::toEulerAnglesXYZ => &[w::rx, w::ry, w::rz],
        w::ToHSV => &[w::hue, w::saturation, w::value],
        w::ToAxisAngle => &[w::axis, w::angle],
        w::GetComponents | w::components => {
            &[w::x, w::y, w::z, w::r00, w::r01, w::r02, w::r10, w::r11, w::r12, w::r20, w::r21, w::r22]
        }
        w::GetBoundingBox => &[w::cframe, w::size],
        w::WorldToViewportPoint => &[w::viewportPoint, w::onScreen],
        w::WorldToScreenPoint => &[w::screenPoint, w::onScreen],
        w::FindPartOnRay | w::FindPartOnRayWithIgnoreList | w::FindPartOnRayWithWhitelist => {
            &[w::part, w::position, w::normal, w::material]
        }
        w::GetGuiInset => &[w::topLeftInset, w::bottomRightInset],
        w::GetUserThumbnailAsync => &[w::thumbnail, w::isReady],
        w::find => &[w::start, w::finish, w::r#match, w::r#match, w::r#match],
        // One for each part of the pattern in parentheses.
        w::r#match => &[w::r#match, w::r#match, w::r#match, w::r#match, w::r#match, w::r#match],
        w::gsub => &[w::replaced, w::count],
        _ => &[],
    }
}

/// What a function with several results gives; `""` is no library.
pub(super) fn library_results(library: Word, member: Word) -> &'static [Word] {
    match (library, member) {
        (w::string, w::find) => &[w::start, w::finish, w::r#match, w::r#match, w::r#match],
        (w::string, w::r#match) => &[w::r#match, w::r#match, w::r#match, w::r#match, w::r#match, w::r#match],
        (w::string, w::gsub) => &[w::replaced, w::count],
        (w::math, w::modf) => &[w::whole, w::fraction],
        (w::math, w::frexp) => &[w::mantissa, w::exponent],
        (w::coroutine, w::resume) => &[w::success, w::result],
        (w::Color3, w::toHSV) => &[w::hue, w::saturation, w::value],
        (w::NOTHING, w::next) => &[w::key, w::value],
        // The old `wait` gives the time waited, then the time it is.
        (w::NOTHING, w::wait) => &[w::elapsed, w::now],
        _ => &[],
    }
}

/// What a member says of what has it, for every word of the vocabulary: it is
/// asked at every use.
#[derive(Clone, Copy)]
struct Member {
    owner: Option<Word>,
    kinds: u8,
}

/// Methods every Instance has.
pub(super) const OF_INSTANCE: u8 = 1;
/// Methods of strings.
pub(super) const OF_STRING: u8 = 2;
/// Methods of the value types of Roblox: what has them is a value, no object.
const OF_VALUE: u8 = 4;
/// Properties and events only things drawn on a screen have.
const ON_SCREEN: u8 = 8;

static MEMBERS: [Member; KNOWN.len()] = {
    let mut members = [Member { owner: None, kinds: 0 }; KNOWN.len()];
    let mut at = 0;
    while at < members.len() {
        let word = Word(at as u32);
        members[at] = Member {
            owner: owned_by(word),
            kinds: has_instance(word) as u8 * OF_INSTANCE
                | has_string(word) as u8 * OF_STRING
                | has_value(word) as u8 * OF_VALUE
                | is_drawn(word) as u8 * ON_SCREEN,
        };
        at += 1;
    }
    members
};

/// Of whom a method is, as bits; none if no value of Luau or Roblox has it.
pub(super) fn kinds(method: Word) -> u8 {
    MEMBERS.get(method.0 as usize).map_or(0, |member| member.kinds & !ON_SCREEN)
}

pub(super) fn of_instance(method: Word) -> bool {
    kinds(method) & OF_INSTANCE != 0
}

pub(super) fn of_string(method: Word) -> bool {
    kinds(method) & OF_STRING != 0
}

pub(super) fn on_screen(field: Word) -> bool {
    MEMBERS.get(field.0 as usize).is_some_and(|member| member.kinds & ON_SCREEN != 0)
}

/// What only one class of Roblox has: what everybody calls one of these.
pub(super) fn owner(member: Word) -> Option<Word> {
    MEMBERS.get(member.0 as usize)?.owner
}

/// Whether the tables and objects of scripts have it as well.
pub(super) fn is_common(member: Word) -> bool {
    matches!(member, w::Rate | w::Drag | w::Emit)
}

/// Whether scripts keep tables with fields like the properties of these.
pub(super) fn is_copied(owner: Word) -> bool {
    matches!(owner, w::emitter | w::beam | w::joint)
}

/// What an emitter, a beam or a joint has. A thing with other fields
/// is a table of the script.
pub(super) const fn of_effect(field: Word) -> bool {
    matches!(owned_by(field), Some(w::emitter | w::beam | w::joint))
        || matches!(field, w::Acceleration | w::EmissionDirection | w::Lifetime | w::RotSpeed | w::Speed | w::Squash
            | w::TimeScale | w::VelocityInheritance | w::VelocitySpread | w::WindAffectsDrag | w::Shape | w::ShapeStyle
            | w::ShapeInOut | w::ShapePartial | w::FlipbookMode | w::FlipbookFramerate | w::FlipbookStartRandom | w::Texture
            | w::LightEmission | w::LightInfluence | w::Brightness | w::ZOffset | w::Attachment0 | w::Attachment1
            | w::FaceCamera | w::Segments | w::TextureLength | w::TextureMode | w::TextureSpeed | w::Part0 | w::Part1
            | w::Active | w::Transform | w::MaxVelocity | w::CurrentAngle | w::DesiredAngle | w::Range | w::Angle | w::Face)
}

const fn owned_by(member: Word) -> Option<Word> {
    Some(match member {
        w::Equipped | w::Unequipped | w::RequiresHandle | w::GripPos | w::ToolTip => w::tool,
        w::Triggered | w::TriggerEnded | w::PromptShown | w::PromptHidden | w::ActionText | w::HoldDuration
        | w::MaxActivationDistance => w::prompt,
        w::MouseButton1Click | w::MouseButton1Down | w::MouseButton1Up | w::AutoButtonColor => w::button,
        w::FocusLost | w::PlaceholderText | w::CaptureFocus | w::ReleaseFocus | w::ClearTextOnFocus => w::textBox,
        w::WalkSpeed | w::HipHeight | w::JumpPower | w::JumpHeight | w::MoveDirection | w::FloorMaterial | w::MoveToFinished
        | w::ChangeState | w::SetStateEnabled | w::EquipTool | w::UnequipTools => w::humanoid,
        w::HumanoidRootPart => w::character,
        w::CharacterAdded | w::CharacterRemoving | w::PlayerGui | w::PlayerScripts | w::leaderstats => w::player,
        w::AssemblyLinearVelocity | w::AssemblyAngularVelocity | w::AssemblyMass | w::TouchEnded | w::CanCollide | w::Anchored
        | w::SetNetworkOwner | w::ApplyImpulse | w::BrickColor | w::CanQuery | w::CanTouch | w::AssemblyCenterOfMass => w::part,
        w::PrimaryPart | w::SetPrimaryPartCFrame | w::GetExtentsSize | w::ScaleTo => w::model,
        w::SoundId | w::PlaybackSpeed | w::TimeLength | w::PlaybackLoudness => w::sound,
        w::AnimationId => w::animation,
        w::KeyframeReached | w::AdjustSpeed | w::AdjustWeight | w::GetMarkerReachedSignal | w::GetTimeOfKeyframe => w::track,
        w::CanvasPosition | w::CanvasSize | w::AbsoluteCanvasSize | w::ScrollingEnabled => w::scrollingFrame,
        w::SpreadAngle | w::LockedToPart | w::FlipbookLayout | w::Rate | w::Drag | w::Emit => w::emitter,
        w::Width0 | w::Width1 | w::CurveSize0 | w::CurveSize1 => w::beam,
        // Of a weld and of a motor.
        w::C0 | w::C1 => w::joint,
        w::WorldPosition | w::WorldCFrame | w::WorldAxis => w::attachment,
        w::FilterType | w::FilterDescendantsInstances => w::raycastParams,
        w::FireServer | w::OnClientEvent | w::FireAllClients | w::FireClient => w::remoteEvent,
        w::InvokeServer | w::InvokeClient => w::remoteFunction,
        w::StudsOffset | w::StudsOffsetWorldSpace | w::Adornee | w::AlwaysOnTop => w::billboardGui,
        _ => return None,
    })
}

/// What only one kind of thing has a method for: its name, and how sure.
pub(super) fn receiver(method: Word) -> Option<(Word, u8)> {
    Some(match method {
        w::ToObjectSpace | w::ToWorldSpace | w::PointToObjectSpace | w::PointToWorldSpace | w::VectorToObjectSpace
        | w::VectorToWorldSpace | w::Inverse | w::GetComponents | w::ToEulerAnglesXYZ | w::ToEulerAnglesYXZ
        | w::toEulerAnglesYXZ | w::ToAxisAngle | w::ToOrientation | w::Orthonormalize => (w::cframe, 45),
        w::Dot | w::Cross | w::FuzzyEq | w::Angle => (w::vector, 41),
        w::Disconnect => (w::connection, 45),
        w::LoadAnimation => (w::animator, 42),
        w::GiveTask => (w::maid, 41),
        w::Computed | w::ForPairs | w::ForValues | w::ForKeys | w::Observer | w::deriveScope | w::Hydrate | w::Spring
        | w::Tween => (w::scope, 50),
        w::innerScope => (w::outerScope, 51),
        w::RegisterType | w::RegisterCommand | w::RegisterHook | w::RegisterTypePrefix | w::RegisterTypeAlias
        | w::RegisterCommandsIn | w::RegisterTypesIn => (w::registry, 45),
        _ => return None,
    })
}

/// Methods Roblox has on some class or other.
pub(super) fn of_roblox(method: Word) -> bool {
    of_instance(method)
        || matches!(method, w::Emit | w::Play | w::Stop | w::Pause | w::Cancel | w::Resume | w::Connect | w::Once | w::Wait
            | w::Disconnect | w::Fire | w::FireServer | w::FireClient | w::FireAllClients | w::InvokeServer | w::Invoke
            | w::MoveTo | w::TakeDamage | w::LoadAnimation | w::Create | w::Raycast | w::Kick | w::Remove | w::GetMass
            | w::ClearAllChildren | w::Lerp | w::Dot | w::Cross | w::Inverse | w::GetPlayers | w::GetTagged)
}

/// The other methods of the objects of Roblox, for the few who ask of names
/// that no rule knows. In order.
const FURTHER: [&str; 357] = [
    "AddAccessory", "AddCustomEmote", "AddEmote", "AddItem", "AddPersistentPlayer", "AddToFilter", "AdjustSpeed",
    "AdjustWeight", "AdvanceToNextPageAsync", "AllowTeleport", "ApplyAngularImpulse", "ApplyDescription",
    "ApplyDescriptionReset", "ApplyImpulse", "ApplyImpulseAtPosition", "AreFriends", "BanAsync",
    "BatchGetPlaceInfo", "BindAction", "BindActionAtPriority", "BindActivate", "BindToClose", "BindToRenderStep",
    "Blockcast", "BreakJoints", "BulkMoveTo", "CanChatWith", "CanCollideWith", "CaptureFocus", "CellCenterToWorld",
    "CellCornerToWorld", "ChangeState", "Chat", "Clear", "ClosestPoint", "CollisionGroupSetCollidable",
    "CollisionGroupsAreCollidable", "ConnectParallel", "CopyRegion", "CreateCollisionGroup", "CreateEditableImage",
    "CreateEditableImageAsync", "CreateEditableMesh", "CreateEditableMeshAsync",
    "CreateHumanoidModelFromDescription", "CreateHumanoidModelFromUserId", "CreatePlaceAsync",
    "CreatePlaceInPlayerInventoryAsync", "DeleteCollisionGroup", "DistanceFromCharacter", "DrawCircle",
    "DrawImage", "DrawImageTransformed", "DrawLine", "DrawRectangle", "EquipTool", "FillBall", "FillBlock",
    "FillCylinder", "FillRegion", "FillWedge", "FilterStringAsync", "FilterStringForBroadcast", "FindPartOnRay",
    "FindPartOnRayWithIgnoreList", "FindPartOnRayWithWhitelist", "FindPartsInRegion3",
    "FindPartsInRegion3WithIgnoreList", "FindPartsInRegion3WithWhiteList", "FormatLocalTime",
    "FormatUniversalTime", "GenerateGUID", "GetAccessories", "GetActor", "GetAllBoundActionInfo",
    "GetAllCollisionGroups", "GetAllTags", "GetAnimationClipAsync", "GetAppliedDescription",
    "GetAssetIdsForPackage", "GetAsync", "GetAttributeChangedSignal", "GetAttributes", "GetBadgeInfoAsync",
    "GetBatchAsync", "GetBoundActionInfo", "GetBundleDetailsAsync", "GetCharacterAppearanceAsync",
    "GetCharacterAppearanceInfoAsync", "GetCollisionGroupId", "GetCollisionGroupName", "GetConnectedGamepads",
    "GetConnectedParts", "GetConnectedWires", "GetCoreGuiEnabled", "GetCountryRegionForPlayerAsync",
    "GetCurrentPage", "GetDataStore", "GetDebugId", "GetDeviceAcceleration", "GetDeviceGravity",
    "GetDeviceRotation", "GetEmotes", "GetEquippedEmotes", "GetExtentsSize", "GetFocusedTextBox",
    "GetFriendsAsync", "GetFriendsOnline", "GetFriendsOnlineAsync", "GetGamepadConnected", "GetGamepadState",
    "GetGlobalDataStore", "GetGroupInfoAsync", "GetGroupsAsync", "GetGuiInset", "GetGuiObjectsAtPosition",
    "GetHumanoidDescriptionFromOutfitId", "GetHumanoidDescriptionFromUserId", "GetImageForKeyCode", "GetInputPins",
    "GetInstanceAddedSignal", "GetInstanceRemovedSignal", "GetJoinData", "GetJoints", "GetKeyframeSequenceAsync",
    "GetKeyframes", "GetKeysPressed", "GetLastForce", "GetLastInputType", "GetMarkerReachedSignal", "GetMarkers",
    "GetMemoryUsageMbForTag", "GetMinutesAfterMidnight", "GetModelCFrame", "GetModelSize", "GetMoonDirection",
    "GetMoonPhase", "GetMouse", "GetMouseButtonsPressed", "GetMouseDelta", "GetMouseLocation", "GetMoveVelocity",
    "GetNameFromUserIdAsync", "GetNavigationGamepads", "GetNetworkOwner", "GetNetworkOwnershipAuto",
    "GetNetworkPing", "GetNextPageAsync", "GetNoCollisionConstraints", "GetOrderedDataStore", "GetOutputPins",
    "GetPartBoundsInBox", "GetPartBoundsInRadius", "GetPartsInPart", "GetPartsObscuringTarget",
    "GetPlayerByUserId", "GetPlayerFromCharacter", "GetPlayerPlaceInstanceAsync", "GetPlayingAnimationTracks",
    "GetPrimaryPartCFrame", "GetProductInfo", "GetProductInfoAsync", "GetRankInGroup", "GetRankInGroupAsync",
    "GetRealPhysicsFPS", "GetReceiveAgeSeconds", "GetRenderCFrame", "GetRequestBudgetForRequestType",
    "GetRoleInGroup", "GetRoleInGroupAsync", "GetRootPart", "GetScale", "GetServerTimeNow", "GetService",
    "GetSortedAsync", "GetState", "GetStateEnabled", "GetStringForKeyCode", "GetStyled", "GetSunDirection",
    "GetSupportedGamepadKeyCodes", "GetTeams", "GetTeleportSetting", "GetTextBoundsAsync", "GetTextSize",
    "GetTimeOfKeyframe", "GetTotalMemoryUsageMb", "GetTouchingParts", "GetTranslationForLocale", "GetTranslator",
    "GetTranslatorForLocaleAsync", "GetTranslatorForPlayer", "GetTranslatorForPlayerAsync", "GetUserCFrame",
    "GetUserIdFromNameAsync", "GetUserThumbnailAsync", "GetVelocityAtPosition", "GetVersionAsync", "GetWaypoints",
    "HasAppearanceLoaded", "HttpGet", "IncrementAsync", "InsertAsync", "IntersectAsync", "Intersects",
    "InvokeClient", "IsBestFriendsWith", "IsClient", "IsEdit", "IsFocused", "IsFriendsWith", "IsFriendsWithAsync",
    "IsGamepadButtonDown", "IsGrounded", "IsInGroup", "IsInGroupAsync", "IsKeyDown", "IsLoaded",
    "IsMouseButtonPressed", "IsNavigationGamepad", "IsRunMode", "IsRunning", "IsServer", "IsStudio",
    "IsTenFootInterface", "IsVerified", "JSONDecode", "JSONEncode", "JumpToIndex", "JumpToTime", "ListKeysAsync",
    "ListVersionsAsync", "LoadAsset", "LoadAssetAsync", "LoadCharacter", "LoadCharacterAsync",
    "LoadCharacterWithHumanoidDescription", "LoadCharacterWithHumanoidDescriptionAsync", "MakeJoints", "Move",
    "NextInteger", "NextNumber", "NextUnitVector", "PlayEmote", "PlayEmoteAndGetAnimTrackById", "PlayLocalSound",
    "PlaySoundAsync", "PostAsync", "PreloadAsync", "PromptBulkPurchase", "PromptBundlePurchase",
    "PromptGameInvite", "PromptGamePassPurchase", "PromptPremiumPurchase", "PromptProductPurchase",
    "PromptPurchase", "PromptSubscriptionPurchase", "PublishAsync", "QueryDescendants", "ReadVoxelChannels",
    "ReadVoxels", "RecenterUserHeadCFrame", "RegisterCollisionGroup", "ReleaseFocus", "RemoveAccessories",
    "RemoveAsync", "RemovePersistentPlayer", "RenameCollisionGroup", "RequestAsync", "RequestStreamAroundAsync",
    "ReserveServer", "ReserveServerAsync", "ResetPropertyToDefault", "SavePlaceAsync", "ScreenPointToRay",
    "ScrollToTop", "SendNotification", "SetAccessories", "SetAsync", "SetCameraPanMode", "SetCollisionGroup",
    "SetCore", "SetCoreGuiEnabled", "SetDesiredAngle", "SetEmotes", "SetEquippedEmotes", "SetInsertPoint",
    "SetKeyframes", "SetMinutesAfterMidnight", "SetMouseCursor", "SetNavigationGamepad", "SetNetworkOwner",
    "SetNetworkOwnershipAuto", "SetPrimaryPartCFrame", "SetStateEnabled", "SetTeleportGui", "SetTeleportSetting",
    "Shapecast", "Spherecast", "SubscribeAsync", "SubtractAsync", "Teleport", "TeleportAsync",
    "TeleportPartyAsync", "TeleportToPlaceInstance", "TeleportToPrivateServer", "ToEulerAngles", "ToIsoDate",
    "ToLocalTime", "ToUniversalTime", "ToWorldCFrame", "TranslateBy", "TranslateByKey", "TweenPosition",
    "TweenSize", "TweenSizeAndPosition", "UnbanAsync", "UnbindAction", "UnbindActivate", "UnbindFromRenderStep",
    "UnequipTools", "UnionAsync", "UnregisterCollisionGroup", "UpdateAsync", "UrlEncode", "UserHasBadgeAsync",
    "UserOwnsGamePassAsync", "ViewportPointToRay", "WhisperChat", "WorldToCell", "WorldToCellPreferEmpty",
    "WorldToCellPreferSolid", "WorldToScreenPoint", "WorldToViewportPoint", "WriteVoxelChannels", "WriteVoxels",
    "ZoomToExtents", "breakJoints", "children", "clone", "components", "connect", "destroy", "disconnect",
    "findFirstChild", "findPartOnRay", "getChildren", "getMass", "getPlayerFromCharacter", "getPlayers",
    "getService", "isA", "isDescendantOf", "loadAnimation", "remove", "takeDamage", "wait",
];

/// Whether Luau or Roblox has a method of this name.
pub(super) fn is_host(method: Word, text: &str) -> bool {
    kinds(method) != 0 || of_roblox(method) || FURTHER.binary_search(&text).is_ok()
}

const fn has_instance(method: Word) -> bool {
    matches!(method, w::FindFirstChild | w::FindFirstChildOfClass | w::FindFirstChildWhichIsA | w::FindFirstAncestor
        | w::WaitForChild | w::GetChildren | w::GetDescendants | w::GetPivot | w::PivotTo | w::Clone | w::Destroy
        | w::GetAttribute | w::SetAttribute | w::GetFullName | w::IsDescendantOf | w::ScaleTo | w::GetBoundingBox | w::IsA
        | w::HasTag | w::AddTag | w::RemoveTag | w::GetTags | w::IsAncestorOf | w::GetPropertyChangedSignal
        | w::FindFirstAncestorOfClass | w::FindFirstAncestorWhichIsA)
}

pub(super) const fn is_drawn(field: Word) -> bool {
    matches!(field, w::Text | w::Image | w::TextColor3 | w::ImageColor3 | w::BackgroundColor3 | w::BackgroundTransparency
        | w::TextTransparency | w::ImageTransparency | w::ImageRectOffset | w::Visible | w::LayoutOrder | w::AbsoluteSize
        | w::AbsolutePosition | w::CanvasPosition | w::CanvasSize | w::AutoButtonColor | w::GroupTransparency | w::AnchorPoint
        | w::MouseButton1Click | w::MouseButton1Down | w::MouseButton1Up | w::Activated | w::ZIndex | w::PlaceholderText
        | w::TextSize | w::TextStrokeTransparency | w::BorderSizePixel)
}

const fn has_string(method: Word) -> bool {
    matches!(method, w::sub | w::gsub | w::gmatch | w::r#match | w::find | w::lower | w::upper | w::split | w::rep | w::byte | w::len
        | w::format)
}

const fn has_value(method: Word) -> bool {
    matches!(method, w::Lerp | w::Dot | w::Cross | w::Unit | w::FuzzyEq | w::Angle | w::Max | w::Min | w::Abs | w::Ceil | w::Floor
        | w::Sign | w::ToObjectSpace | w::ToWorldSpace | w::PointToObjectSpace | w::PointToWorldSpace
        | w::VectorToObjectSpace | w::VectorToWorldSpace | w::Inverse | w::GetComponents | w::ToEulerAnglesXYZ
        | w::ToEulerAnglesYXZ | w::ToAxisAngle | w::ToOrientation | w::Orthonormalize | w::ToHSV | w::ToHex)
}
