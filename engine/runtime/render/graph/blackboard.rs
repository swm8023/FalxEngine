use super::execute::PassContext;
use super::handle::{RgHandle, TextureTag};
use super::params::{RgParamBinder, RgPassParams};
use super::pass::PassBuilder;
use crate::foundation::{Error, Result};
use std::any::{Any, TypeId, type_name};
use std::collections::HashMap;
use std::marker::PhantomData;

/// Scoped frame blackboard supporting parent-chain lookup across nested views.
pub struct Blackboard {
    scopes: Vec<HashMap<TypeId, Box<dyn Any>>>,
}

impl Default for Blackboard {
    fn default() -> Self {
        Self {
            scopes: vec![HashMap::new()],
        }
    }
}

impl Blackboard {
    pub fn clear(&mut self) {
        self.scopes.truncate(1);
        if let Some(root) = self.scopes.first_mut() {
            root.clear();
        } else {
            self.scopes.push(HashMap::new());
        }
    }

    pub fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    pub fn depth(&self) -> usize {
        self.scopes.len()
    }

    pub fn insert<T: 'static>(&mut self, value: T) {
        if let Some(top) = self.scopes.last_mut() {
            top.insert(TypeId::of::<T>(), Box::new(value));
        }
    }

    pub fn get<T: 'static>(&self) -> Option<&T> {
        let id = TypeId::of::<T>();
        for scope in self.scopes.iter().rev() {
            if let Some(entry) = scope.get(&id) {
                return entry.downcast_ref::<T>();
            }
        }
        None
    }

    pub fn require<T: 'static>(&self) -> Result<&T> {
        self.get::<T>()
            .ok_or_else(|| Error(format!("missing blackboard entry {}", type_name::<T>())))
    }

    pub fn get_mut<T: 'static>(&mut self) -> Option<&mut T> {
        let id = TypeId::of::<T>();
        for scope in self.scopes.iter_mut().rev() {
            if let Some(entry) = scope.get_mut(&id) {
                return entry.downcast_mut::<T>();
            }
        }
        None
    }

    pub fn require_mut<T: 'static>(&mut self) -> Result<&mut T> {
        self.get_mut::<T>()
            .ok_or_else(|| Error(format!("missing blackboard entry {}", type_name::<T>())))
    }
}

/// Trait implemented by reusable parameter blocks fetched automatically from the scoped Blackboard.
pub trait RgFromBlackboard: Sized {
    fn from_blackboard(bb: &Blackboard) -> Result<Self>;
}

/// Trait implemented by Blackboard entries that expose the active view's depth texture.
pub trait RgDepthProvider: 'static {
    fn depth_texture(&self) -> RgHandle<TextureTag>;
}

/// Zero-sized marker field enabling `#[rg(from_blackboard)]` inside `#[derive(RgPassParams)]`.
#[derive(Debug)]
pub struct FromBlackboard<T>(PhantomData<fn() -> T>);

impl<T> Default for FromBlackboard<T> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

impl<T> Copy for FromBlackboard<T> {}
impl<T> Clone for FromBlackboard<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> FromBlackboard<T> {
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

/// Internal glue trait consumed by `#[derive(RgPassParams)]` for `#[rg(from_blackboard)]` fields.
pub trait RgBlackboardParam {
    type Inner: RgPassParams;

    fn resolve(bb: &Blackboard) -> Result<Self::Inner>;

    fn declare_inner<'g, 'a, Env>(
        inner: Self::Inner,
        pass: &mut PassBuilder<'g, 'a, Env>,
    ) -> Result<<Self::Inner as RgPassParams>::Bound> {
        inner.declare(pass)
    }
}

impl<T: RgFromBlackboard + RgPassParams> RgBlackboardParam for FromBlackboard<T> {
    type Inner = T;

    fn resolve(bb: &Blackboard) -> Result<Self::Inner> {
        T::from_blackboard(bb)
    }
}

impl<T: RgFromBlackboard + RgPassParams> RgPassParams for FromBlackboard<T> {
    type Bound = T::Bound;

    fn declare<'g, 'a, Env>(self, pass: &mut PassBuilder<'g, 'a, Env>) -> Result<Self::Bound> {
        T::from_blackboard(pass.blackboard())?.declare(pass)
    }

    fn write_bindings<Env>(
        bound: &Self::Bound,
        ctx: &PassContext<'_, Env>,
        binder: &mut dyn RgParamBinder,
    ) -> Result<()> {
        T::write_bindings(bound, ctx, binder)
    }

    fn collect_schema(out: &mut Vec<super::params::ParamSlotSchema>) {
        T::collect_schema(out);
    }
}
