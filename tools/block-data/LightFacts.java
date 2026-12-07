import net.minecraft.SharedConstants;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.block.Block;
public class LightFacts {
 public static void main(String[] args) throws Exception {
  SharedConstants.tryDetectVersion(); Bootstrap.bootStrap();
  int count=Block.BLOCK_STATE_REGISTRY.size(); byte[] out=new byte[count];
  for(var state:Block.BLOCK_STATE_REGISTRY){int id=Block.BLOCK_STATE_REGISTRY.getId(state); int emission=state.getLightEmission(); int opacity=Math.min(15,state.getLightDampening()); out[id]=(byte)((emission<<4)|opacity);}
  java.nio.file.Files.write(java.nio.file.Path.of(args[0]),out);
 }
}
