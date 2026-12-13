use crate::InferenceError;
use omni_quant::PackedTensor;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind { Cpu, Cuda, Metal, Vulkan }
#[derive(Debug, Clone, Copy)]
pub struct BackendCapabilities { pub kind: BackendKind, pub supports_f16: bool, pub supports_i8: bool, pub supports_i4: bool, pub supports_streaming: bool, pub device_memory_bytes: Option<u64> }
#[derive(Debug, Clone, Copy)]
pub enum DeviceRequest { Auto, Cpu, Cuda, Metal, Vulkan }
#[derive(Debug, Clone, PartialEq)]
pub struct Tensor { pub shape: Vec<usize>, pub values: Vec<f32> }
impl Tensor {
 pub fn new(shape:Vec<usize>,values:Vec<f32>)->Result<Self,InferenceError>{
  let expected=shape.iter().try_fold(1_usize,|n,d|n.checked_mul(*d)).ok_or_else(||InferenceError::InvalidModel("tensor dimensions overflow".into()))?;
  if expected!=values.len(){return Err(InferenceError::ShapeMismatch{expected,actual:values.len()});}
  if values.iter().any(|v|!v.is_finite()){return Err(InferenceError::InvalidModel("tensor contains non-finite values".into()));}
  Ok(Self{shape,values})
 }
 pub fn matmul(&self,rhs:&Self)->Result<Self,InferenceError>{
  if self.shape.len()!=2||rhs.shape.len()!=2||self.shape[1]!=rhs.shape[0]{return Err(InferenceError::InvalidModel("matmul requires [M,K] x [K,N] tensors".into()));}
  let(m,k,n)=(self.shape[0],self.shape[1],rhs.shape[1]);
  let mut out=vec![0.0_f32;m.checked_mul(n).ok_or_else(||InferenceError::InvalidModel("matmul output dimensions overflow".into()))?];
  for i in 0..m{for p in 0..k{let a=f64::from(self.values[i*k+p]);for j in 0..n{let ix=i*n+j;let v=f64::from(out[ix])+a*f64::from(rhs.values[p*n+j]);if !v.is_finite()||v.abs()>f64::from(f32::MAX){return Err(InferenceError::InvalidModel("matmul arithmetic overflow".into()));}out[ix]=v as f32;}}}
  Self::new(vec![m,n],out)
 }
}
pub trait ExecutionBackend:Send+Sync{fn capabilities(&self)->BackendCapabilities;fn forward(&self,input:&Tensor,weights:&PackedTensor)->Result<Tensor,InferenceError>;}
#[derive(Debug,Default,Clone,Copy)]pub struct CpuBackend;
impl ExecutionBackend for CpuBackend{
 fn capabilities(&self)->BackendCapabilities{BackendCapabilities{kind:BackendKind::Cpu,supports_f16:false,supports_i8:true,supports_i4:true,supports_streaming:true,device_memory_bytes:None}}
 fn forward(&self,input:&Tensor,weights:&PackedTensor)->Result<Tensor,InferenceError>{
  let(batch,k,vector)=match input.shape.as_slice(){[k]=>(1,*k,true),[b,k]=>(*b,*k,false),_=>return Err(InferenceError::InvalidModel("CPU packed linear expects [K] or [B,K] input".into()))};
  if k==0||weights.elements==0||weights.elements%k!=0{return Err(InferenceError::InvalidModel("packed weight count must be a positive multiple of input features".into()));}
  if !weights.scale.is_finite()||weights.scale<=0.0{return Err(InferenceError::InvalidModel("invalid packed weight scale".into()));}
  if weights.data.len()!=weights.elements.div_ceil(2){return Err(InferenceError::InvalidModel("invalid packed INT4 buffer length".into()));}
  let n=weights.elements/k;let mut out=vec![0.0_f32;batch.checked_mul(n).ok_or_else(||InferenceError::InvalidModel("linear output dimensions overflow".into()))?];
  for b in 0..batch{for o in 0..n{let mut sum=0.0_f64;for i in 0..k{let wi=o*k+i;let byte=weights.data[wi/2];let raw=if wi%2==0{byte&15}else{byte>>4};let q=if raw&8!=0{i32::from(raw)-16}else{i32::from(raw)};sum+=f64::from(q)*f64::from(weights.scale)*f64::from(input.values[b*k+i]);}if !sum.is_finite()||sum.abs()>f64::from(f32::MAX){return Err(InferenceError::InvalidModel("CPU linear arithmetic overflow".into()));}out[b*n+o]=sum as f32;}}
  Tensor::new(if vector{vec![n]}else{vec![batch,n]},out)
 }
}
pub fn resolve_backend(request:DeviceRequest)->Result<CpuBackend,InferenceError>{match request{DeviceRequest::Auto|DeviceRequest::Cpu=>Ok(CpuBackend),DeviceRequest::Cuda=>Err(InferenceError::BackendUnavailable("CUDA adapter is not compiled into this build".into())),DeviceRequest::Metal=>Err(InferenceError::BackendUnavailable("Metal adapter is not compiled into this build".into())),DeviceRequest::Vulkan=>Err(InferenceError::BackendUnavailable("Vulkan adapter is not compiled into this build".into()))}}
